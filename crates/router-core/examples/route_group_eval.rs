//! No-network group baseline; see eval/route_groups/README.md.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use router_core::affinity::{AffinityKey, AffinityStore, AffinityTarget};
use router_core::config::{Config, ModelAlias, Protocol, RouteMember, RouteNoMatch, Tier};
use router_core::routing::selector::{
    preview_route_decision, select_chat_route_for_model, select_messages_route_for_model,
    select_route_plan_for_model,
};
use router_core::routing::{
    DifficultyInput, PreviewInbound, PreviewRouteInput, RequiredCapabilities, RouteRequest,
    RuntimeModeOverride,
};
use serde::Deserialize;

const GROUP_MODEL: &str = "route/legacy";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Responsibility {
    id: String,
    member: RouteMember,
    description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    version: u32,
    scope: String,
    responsibilities: Vec<Responsibility>,
    legacy: Config,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum ExpectedMember {
    One(String),
    Allowed(Vec<String>),
}

impl ExpectedMember {
    fn members(&self) -> Vec<&str> {
        match self {
            Self::One(member) => vec![member.as_str()],
            Self::Allowed(members) => members.iter().map(String::as_str).collect(),
        }
    }
    fn undecided(&self) -> bool {
        matches!(self, Self::One(member) if member == "undecided")
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Scenario {
    #[default]
    Standard,
    RejectOnNoMatch,
    BoundGemini,
    BoundOutsideGroup,
    BoundMissing,
    NoQualifiedMembers,
    TargetUnavailable,
    BudgetUnestimable,
}

impl Scenario {
    fn bound(self) -> bool {
        matches!(
            self,
            Self::BoundGemini | Self::BoundOutsideGroup | Self::BoundMissing
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    family: String,
    source_id: String,
    category: String,
    inbound: PreviewInbound,
    user_text: String,
    prior_user_texts: Vec<String>,
    simulate_tool_error: bool,
    require_images: bool,
    require_structured_output: bool,
    expected_member: ExpectedMember,
    allow_remote_classifier: bool,
    notes: String,
    #[serde(default)]
    scenario: Scenario,
    expected_error: Option<String>,
    #[serde(default)]
    pending_runtime_checks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Strategy {
    Legacy,
    HybridV1,
}

impl Strategy {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "legacy" => Ok(Self::Legacy),
            "hybrid_v1" => Ok(Self::HybridV1),
            other => Err(format!(
                "unknown strategy '{other}'; expected legacy or hybrid_v1"
            )),
        }
    }
    // Future strategies must normalize the SAME shared no-I/O runtime decision,
    // not introduce a second keyword matcher in this evaluator.
    fn evaluate(self, prepared: &Prepared) -> Outcome {
        match self {
            Self::Legacy => prepared.legacy(),
            Self::HybridV1 => prepared.hybrid(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Rule,
    LocalRole,
    Remote,
    Default,
    Binding,
    NoMatchReject,
    PendingRemote,
    Rejected,
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    member: Option<RouteMember>, // actual selection only, NEVER an error's intended target
    source: Source,
    matched_rule: Option<String>,
    error: Option<String>,
    hybrid: bool,
}

impl Outcome {
    fn new(
        member: Option<RouteMember>,
        matched_rule: Option<String>,
        error: Option<String>,
        no_match_reject: bool,
        bound: bool,
    ) -> Self {
        let source = if error.is_some() {
            if no_match_reject {
                Source::NoMatchReject
            } else {
                Source::Rejected
            }
        } else if bound {
            Source::Binding
        } else if matched_rule.as_deref() == Some("default") {
            Source::Default
        } else {
            Source::Rule
        };
        Self {
            member,
            source,
            matched_rule,
            error,
            hybrid: false,
        }
    }
    fn no_match(&self) -> bool {
        matches!(
            self.source,
            Source::Default | Source::NoMatchReject | Source::PendingRemote
        )
    }
    fn correct(&self, case: &Case, config: &Config) -> bool {
        if let Some(expected) = &case.expected_error {
            return self.member.is_none() && self.error.as_ref() == Some(expected);
        }
        if case.expected_member.undecided() {
            // A default selection is NOT abstention, even if its route tag says
            // unrecognized. Expose this legacy weakness rather than crediting it.
            return self.source == Source::NoMatchReject;
        }
        self.error.is_none()
            && self.member.as_ref().is_some_and(|actual| {
                case.expected_member.members().iter().any(|id| {
                    config.route_groups[0]
                        .members
                        .iter()
                        .any(|member| member.id == *id && member == actual)
                })
            })
    }
    fn remote_estimate(&self, case: &Case) -> bool {
        if self.hybrid {
            return self.source == Source::PendingRemote;
        }
        self.no_match() && case.allow_remote_classifier && !case.scenario.bound()
    }
}

struct Prepared {
    config: Config,
    affinity: AffinityStore,
    input: PreviewRouteInput,
    native: Option<RouteRequest>,
    bound: bool,
}

impl Prepared {
    #[cfg(test)]
    fn new(fixture: &Fixture, case: &Case) -> Self {
        Self::with_strategy(fixture, case, Strategy::Legacy)
    }

    fn with_strategy(fixture: &Fixture, case: &Case, strategy: Strategy) -> Self {
        let mut config = fixture.legacy.clone();
        if strategy == Strategy::HybridV1 {
            use router_core::config::{
                RoleBuiltinTemplate, RoleLocalEvidence, RouteGroupStrategy, RouteRoleConfig,
            };
            let group = &mut config.route_groups[0];
            group.strategy = RouteGroupStrategy::HybridV1;
            // Explicit signal rule only. Do not reinterpret frozen legacy keywords.
            group.hard_rules = group
                .rules
                .iter()
                .filter(|r| r.id == "structured-tool-error")
                .cloned()
                .collect();
            group.rules.clear();
            group.roles = fixture
                .responsibilities
                .iter()
                .map(|duty| RouteRoleConfig {
                    id: duty.id.clone(),
                    name: duty.id.clone(),
                    description: Some(duty.description.clone()),
                    target: duty.member.clone(),
                    fallback_members: Vec::new(),
                    evidence: RoleLocalEvidence {
                        builtin_template: Some(match duty.id.as_str() {
                            "backend-research" => RoleBuiltinTemplate::EngineeringAnalysis,
                            "writing-transform" => RoleBuiltinTemplate::WritingTranslation,
                            "general-light" => RoleBuiltinTemplate::GeneralLight,
                            _ => unreachable!("fixed fixture duties"),
                        }),
                        ..Default::default()
                    },
                    positive_examples: Vec::new(),
                    negative_examples: Vec::new(),
                })
                .collect();
            group.classifier.as_mut().unwrap().enabled = case.allow_remote_classifier;
        }
        let affinity = AffinityStore::new(Duration::from_secs(60), 16);
        match case.scenario {
            Scenario::RejectOnNoMatch => config.route_groups[0].on_no_match = RouteNoMatch::Reject,
            Scenario::NoQualifiedMembers => {
                for model in &mut config.models {
                    model.capabilities.images = false;
                }
            }
            Scenario::TargetUnavailable => {
                config
                    .models
                    .iter_mut()
                    .find(|model| model.id == "gpt")
                    .unwrap()
                    .context_window = 1;
            }
            Scenario::BudgetUnestimable => config.routing.max_request_cost_usd = Some(1.0),
            _ => {}
        }
        let input = PreviewRouteInput {
            inbound: Some(case.inbound),
            requested_model: GROUP_MODEL.into(),
            user_text: case.user_text.clone(),
            prior_user_texts: case.prior_user_texts.clone(),
            simulate_tool_error: case.simulate_tool_error,
            require_images: case.require_images,
            require_structured_output: case.require_structured_output,
            estimated_input_tokens: Some(64),
            ..Default::default()
        };
        // Preview has no affinity/budget-unestimable fields. Only those cases
        // use its equivalent public selector, with the same fixed token sizes.
        let native = if case.scenario.bound() || case.scenario == Scenario::BudgetUnestimable {
            let protocol = if case.inbound == PreviewInbound::Messages {
                Protocol::Messages
            } else {
                Protocol::Responses
            };
            let mut keys = Vec::new();
            if case.scenario.bound() {
                let key = AffinityKey::ResponseId(format!("offline-{}", case.id));
                if case.scenario != Scenario::BoundMissing {
                    let id = if case.scenario == Scenario::BoundOutsideGroup {
                        let mut outsider = config.models[1].clone();
                        outsider.id = "outside-group".into();
                        config.models.push(outsider);
                        "outside-group"
                    } else {
                        "gemini"
                    };
                    affinity.record(
                        key.clone(),
                        AffinityTarget {
                            protocol,
                            provider: "offline".into(),
                            model_id: id.into(),
                            tier: Tier::Flagship,
                        },
                    );
                }
                keys.push(key);
            }
            Some(RouteRequest {
                protocol,
                alias: ModelAlias::Auto,
                required_capabilities: RequiredCapabilities {
                    text: true,
                    function_tools: case.simulate_tool_error,
                    images: case.require_images,
                    structured_output: case.require_structured_output,
                    ..Default::default()
                },
                estimated_input_tokens: 64,
                effective_max_output_tokens: config.routing.default_max_output_tokens,
                unestimable_for_budget: case.scenario == Scenario::BudgetUnestimable,
                affinity_keys: keys,
                has_portable_history: !case.prior_user_texts.is_empty(),
                difficulty: DifficultyInput {
                    latest_user_text: case.user_text.clone(),
                    prior_user_texts: case.prior_user_texts.clone(),
                    prior_assistant_turns: case.prior_user_texts.len(),
                    has_new_user_turn: !case.user_text.trim().is_empty(),
                    ..Default::default()
                },
            })
        } else {
            None
        };
        Self {
            config,
            affinity,
            input,
            native,
            bound: case.scenario.bound(),
        }
    }

    fn legacy(&self) -> Outcome {
        self.shared_outcome(false)
    }

    fn hybrid(&self) -> Outcome {
        self.shared_outcome(true)
    }

    fn shared_outcome(&self, hybrid: bool) -> Outcome {
        if let Some(req) = &self.native {
            let result = match self.input.inbound.unwrap() {
                PreviewInbound::Responses => select_route_plan_for_model(
                    &self.config,
                    &self.affinity,
                    req,
                    RuntimeModeOverride::Auto,
                    GROUP_MODEL,
                ),
                PreviewInbound::Messages => select_messages_route_for_model(
                    &self.config,
                    &self.affinity,
                    req,
                    RuntimeModeOverride::Auto,
                    GROUP_MODEL,
                )
                .map(|(plan, _)| plan),
                PreviewInbound::Chat => select_chat_route_for_model(
                    &self.config,
                    &self.affinity,
                    req,
                    RuntimeModeOverride::Auto,
                    GROUP_MODEL,
                )
                .map(|(plan, _)| plan),
            };
            if hybrid {
                return match result {
                    Ok(plan) => {
                        let source = match plan.audit.decision_layer.as_deref() {
                            Some("hard_rule") => Source::Rule,
                            Some("local_role") => Source::LocalRole,
                            Some("remote_classifier") => Source::Remote,
                            Some("protection") => Source::Binding,
                            Some("no_match") => Source::Default,
                            _ => Source::Rule,
                        };
                        Outcome {
                            member: Some(RouteMember {
                                provider: plan.primary.provider,
                                id: plan.primary.model_id,
                            }),
                            source,
                            matched_rule: plan.matched_rule.or(plan.audit.matched_role),
                            error: None,
                            hybrid: true,
                        }
                    }
                    Err(error) => Outcome {
                        member: None,
                        source: if error.message.contains("on_no_match is reject") {
                            Source::NoMatchReject
                        } else {
                            Source::Rejected
                        },
                        matched_rule: error.matched_rule.or(error.audit.matched_role),
                        error: Some(error.kind.code().into()),
                        hybrid: true,
                    },
                };
            }
            match result {
                Ok(plan) => Outcome::new(
                    Some(RouteMember {
                        provider: plan.primary.provider,
                        id: plan.primary.model_id,
                    }),
                    plan.matched_rule,
                    None,
                    false,
                    self.bound,
                ),
                Err(error) => Outcome::new(
                    None,
                    error.matched_rule,
                    Some(error.kind.code().into()),
                    error.message.contains("on_no_match is reject"),
                    self.bound,
                ),
            }
        } else {
            let result = preview_route_decision(
                &self.config,
                &self.affinity,
                RuntimeModeOverride::Auto,
                &self.input,
            );
            if result.pending_remote_classifier == Some(true) {
                return Outcome {
                    member: None,
                    source: Source::PendingRemote,
                    matched_rule: None,
                    error: None,
                    hybrid,
                };
            }
            let member = if result.ok {
                result
                    .selected_provider
                    .zip(result.selected_model)
                    .map(|(provider, id)| RouteMember { provider, id })
            } else {
                None
            };
            let no_match_reject = result
                .error_message
                .as_deref()
                .is_some_and(|message| message.contains("on_no_match is reject"));
            if hybrid {
                let source = if !result.ok {
                    if no_match_reject {
                        Source::NoMatchReject
                    } else {
                        Source::Rejected
                    }
                } else if result.decision_layer.as_deref() == Some("hard_rule") {
                    Source::Rule
                } else if result.decision_layer.as_deref() == Some("local_role") {
                    Source::LocalRole
                } else if result.decision_layer.as_deref() == Some("remote_classifier") {
                    Source::Remote
                } else if result.decision_layer.as_deref() == Some("no_match") {
                    Source::Default
                } else {
                    Source::Rule
                };
                return Outcome {
                    member,
                    source,
                    matched_rule: result.matched_rule.or(result.matched_role),
                    error: (!result.ok).then_some(result.reason_code),
                    hybrid: true,
                };
            }
            Outcome::new(
                member,
                result.matched_rule,
                (!result.ok).then_some(result.reason_code),
                no_match_reject,
                false,
            )
        }
    }
}

struct LabeledCase {
    split: &'static str,
    case: Case,
}

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/route_groups")
}

fn load_fixture(dir: &Path) -> Result<Fixture, String> {
    let raw = std::fs::read_to_string(dir.join("fixture_group.toml")).map_err(|e| e.to_string())?;
    let fixture: Fixture = toml::from_str(&raw).map_err(|e| e.to_string())?;
    fixture
        .legacy
        .validate_structure()
        .map_err(|e| e.to_string())?;
    if fixture.version != 1
        || fixture.scope.trim().is_empty()
        || fixture.legacy.route_groups.len() != 1
        || fixture.legacy.route_groups[0].id != "legacy"
        || fixture.legacy.route_groups[0]
            .classifier
            .as_ref()
            .is_some_and(|c| c.enabled)
    {
        return Err("expected version 1, one legacy group and disabled remote classifier".into());
    }
    let mut ids = BTreeSet::new();
    for duty in &fixture.responsibilities {
        if !ids.insert(&duty.id)
            || duty.description.trim().is_empty()
            || !fixture.legacy.route_groups[0]
                .members
                .contains(&duty.member)
        {
            return Err("invalid responsibility ID, description or provider/id mapping".into());
        }
    }
    if ids.len() != 3 {
        return Err("fixture must fix the three example responsibilities".into());
    }
    Ok(fixture)
}

fn load_cases(dir: &Path, fixture: &Fixture) -> Result<Vec<LabeledCase>, String> {
    let mut cases = Vec::new();
    // ALWAYS read both splits, even for a calibration-only run: no silent leakage.
    for split in ["calibration", "holdout"] {
        let path = dir.join(format!("{split}.jsonl"));
        let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let start = cases.len();
        for (line, text) in raw.lines().enumerate() {
            if text.trim().is_empty() {
                continue;
            }
            let case: Case = serde_json::from_str(text)
                .map_err(|e| format!("{}:{}: {e}", path.display(), line + 1))?;
            cases.push(LabeledCase { split, case });
        }
        if cases.len() == start {
            return Err(format!("empty split: {split}"));
        }
    }
    validate_cases(&cases, fixture)?;
    Ok(cases)
}

fn validate_cases(cases: &[LabeledCase], fixture: &Fixture) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let mut families = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut texts = BTreeMap::new();
    for labeled in cases {
        let case = &labeled.case;
        if !ids.insert(&case.id) {
            return Err(format!("duplicate case id {}", case.id));
        }
        if [
            &case.id,
            &case.family,
            &case.source_id,
            &case.category,
            &case.user_text,
            &case.notes,
        ]
        .iter()
        .any(|text| text.trim().is_empty())
        {
            return Err(format!("empty required annotation: {}", case.id));
        }
        if families
            .insert(&case.family, labeled.split)
            .is_some_and(|old| old != labeled.split)
        {
            return Err(format!("task family leaks across splits: {}", case.family));
        }
        if sources
            .insert(&case.source_id, (labeled.split, &case.family))
            .is_some_and(|old| old != (labeled.split, &case.family))
        {
            return Err(format!("source relabeled or leaked: {}", case.source_id));
        }
        // Labels cannot detect arbitrary translations; human source_id/family
        // annotation is authoritative. This catches identical text relabeled to
        // evade those labels, including text carried as prior user turns.
        for text in std::iter::once(&case.user_text).chain(&case.prior_user_texts) {
            let key = text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if !key.is_empty()
                && texts
                    .insert(key, labeled.split)
                    .is_some_and(|old| old != labeled.split)
            {
                return Err(format!(
                    "same user text appears in both splits: {}",
                    case.id
                ));
            }
        }
        let members = case.expected_member.members();
        if members.is_empty()
            || members.iter().collect::<BTreeSet<_>>().len() != members.len()
            || (!case.expected_member.undecided()
                && members.iter().any(|id| {
                    !fixture.legacy.route_groups[0]
                        .members
                        .iter()
                        .any(|member| member.id == *id)
                }))
        {
            return Err(format!("invalid expected_member: {}", case.id));
        }
        if case.scenario.bound()
            && (case.allow_remote_classifier || case.inbound != PreviewInbound::Responses)
        {
            return Err(format!(
                "binding probe requires Responses and remote disabled: {}",
                case.id
            ));
        }
    }
    Ok(())
}

struct Observation<'a> {
    labeled: &'a LabeledCase,
    outcome: Outcome,
    elapsed_ns: u128,
    correct: bool,
}

fn ratio(numerator: usize, denominator: usize) -> String {
    if denominator == 0 {
        format!("{numerator}/{denominator} (N/A)")
    } else {
        format!(
            "{numerator}/{denominator} ({:.2}%)",
            100.0 * numerator as f64 / denominator as f64
        )
    }
}

fn p95_rank(count: usize) -> Option<usize> {
    (count != 0).then(|| (count * 95).div_ceil(100))
}

fn report(label: &str, rows: &[&Observation<'_>]) {
    let count = rows.len();
    let mut categories: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for row in rows {
        let stats = categories.entry(&row.labeled.case.category).or_default();
        stats.0 += usize::from(!row.correct);
        stats.1 += 1;
    }
    println!("\nSPLIT {label}: {count} cases");
    for (category, (wrong, total)) in categories {
        println!("CATEGORY {category}: misrouted={}", ratio(wrong, total));
    }
    let count_if = |predicate: &dyn Fn(&Observation<'_>) -> bool| {
        rows.iter().filter(|row| predicate(row)).count()
    };
    let direct =
        |row: &Observation<'_>| matches!(row.outcome.source, Source::Rule | Source::LocalRole);
    let judgable = |row: &Observation<'_>| {
        let case = &row.labeled.case;
        !case.scenario.bound() && case.expected_error.is_none() && !case.expected_member.undecided()
    };
    println!(
        "TOTAL_MISMATCH: {}",
        ratio(count_if(&|row| !row.correct), count)
    );
    println!(
        "LOCAL_DIRECT_ACCURACY: {}",
        ratio(
            count_if(&|row| direct(row) && row.correct),
            count_if(&direct)
        )
    );
    println!(
        "LOCAL_DIRECT_COVERAGE: {}",
        ratio(
            count_if(&|row| judgable(row) && direct(row)),
            count_if(&judgable)
        )
    );
    let unbound = count_if(&|row| !row.labeled.case.scenario.bound());
    println!("FORCED_BINDING_EXCLUDED: {}", ratio(count - unbound, count));
    println!(
        "LEGACY_NO_MATCH_PROXY: {}",
        ratio(count_if(&|row| row.outcome.no_match()), unbound)
    );
    println!(
        "  DEFAULT_SELECTION: {}",
        ratio(
            count_if(&|row| row.outcome.source == Source::Default),
            unbound
        )
    );
    println!(
        "  NO_MATCH_REJECT: {}",
        ratio(
            count_if(&|row| row.outcome.source == Source::NoMatchReject),
            unbound
        )
    );
    println!(
        "ESTIMATED_REMOTE_IF_OPTED_IN (NOT CALLED): {}",
        ratio(
            count_if(&|row| row.outcome.remote_estimate(&row.labeled.case)),
            unbound
        )
    );
    println!(
        "REMOTE_DISALLOWED_NO_MATCH: {}",
        ratio(
            count_if(&|row| row.outcome.no_match() && !row.labeled.case.allow_remote_classifier),
            unbound
        )
    );
    println!(
        "PENDING_RUNTIME_CASES (NOT EXECUTED): {}",
        ratio(
            count_if(&|row| !row.labeled.case.pending_runtime_checks.is_empty()),
            count
        )
    );
    let mut nanos: Vec<_> = rows.iter().map(|row| row.elapsed_ns).collect();
    nanos.sort_unstable();
    if let Some(rank) = p95_rank(count) {
        println!("ROUTING_P95_US: {:.3} (nearest-rank {rank}/{count}; one timed local decision per case)", nanos[rank - 1] as f64 / 1000.0);
    }
}

fn options(args: impl IntoIterator<Item = String>) -> Result<Option<(String, Strategy)>, String> {
    let mut args = args.into_iter();
    let mut split = "all".to_string();
    let mut strategy = Strategy::Legacy;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--split" => {
                split = args
                    .next()
                    .ok_or("--split requires calibration|holdout|all")?;
                if !matches!(split.as_str(), "calibration" | "holdout" | "all") {
                    return Err(format!("invalid split '{split}'"));
                }
            }
            "--strategy" => {
                strategy = Strategy::parse(&args.next().ok_or("--strategy requires a value")?)?
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(Some((split, strategy)))
}

fn run() -> Result<(), String> {
    let Some((split, strategy)) = options(std::env::args().skip(1))? else {
        println!("route_group_eval --split calibration|holdout|all --strategy legacy|hybrid_v1");
        println!("Shared runtime local decision and budget gate. No upstream/classifier calls.");
        return Ok(());
    };
    let dir = data_dir();
    let fixture = load_fixture(&dir)?;
    let cases = load_cases(&dir, &fixture)?;
    println!(
        "Route Group Offline Evaluation: strategy={strategy:?}; fixture_version={}",
        fixture.version
    );
    println!("Network disabled: no client, gateway, classifier or business upstream is started.");
    println!("Mismatches are measured, NOT a success gate. Pending remote results are NOT final member selections.");
    let mut observations = Vec::new();
    for labeled in cases
        .iter()
        .filter(|row| split == "all" || row.split == split)
    {
        let case = &labeled.case;
        let prepared = Prepared::with_strategy(&fixture, case, strategy);
        let started = Instant::now();
        let outcome = strategy.evaluate(&prepared);
        let elapsed_ns = started.elapsed().as_nanos();
        // Replay is untimed and uses fresh per-request state: no global last model.
        if outcome != strategy.evaluate(&Prepared::with_strategy(&fixture, case, strategy)) {
            return Err(format!("non-deterministic decision: {}", case.id));
        }
        let correct = outcome.correct(case, &fixture.legacy);
        println!("CASE {} {} category={} expected={:?} selected={:?} source={:?} rule={:?} error={:?} remote_estimate={}",
            case.id, if correct { "MATCH" } else { "MISMATCH" }, case.category,
            case.expected_member, outcome.member, outcome.source, outcome.matched_rule,
            outcome.error, outcome.remote_estimate(case));
        if !case.pending_runtime_checks.is_empty() {
            println!(
                "  PENDING_NOT_EXECUTED: {}",
                case.pending_runtime_checks.join(", ")
            );
        }
        observations.push(Observation {
            labeled,
            outcome,
            elapsed_ns,
            correct,
        });
    }
    for label in ["calibration", "holdout", "all"] {
        if split != "all" && split != label {
            continue;
        }
        let rows: Vec<_> = observations
            .iter()
            .filter(|row| label == "all" || row.labeled.split == label)
            .collect();
        report(label, &rows);
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("route_group_eval: {error}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dataset() -> (Fixture, Vec<LabeledCase>) {
        let fixture = load_fixture(&data_dir()).unwrap();
        let cases = load_cases(&data_dir(), &fixture).unwrap();
        (fixture, cases)
    }

    fn find<'a>(cases: &'a [LabeledCase], id: &str) -> &'a Case {
        &cases.iter().find(|row| row.case.id == id).unwrap().case
    }

    #[test]
    fn fixture_and_split_annotations_are_valid() {
        let (fixture, cases) = dataset();
        assert_eq!(fixture.legacy.route_groups[0].rules.len(), 8);
        assert_eq!(
            fixture.legacy.providers[0].base_url,
            "https://route-group-eval.invalid/v1"
        );
        for text in [
            "What is the capital of France?",
            "explain capital gains tax",
            "my_api_key",
            "apiary",
            "调用API接口",
            "write a haiku",
            "帮我写一首诗",
            "写一首关于数据库的诗",
            "写一个爬虫",
            "请实现一个数据库迁移脚本",
            "实现爬虫 快点",
            "帮我快速总结一下：明天的早会改到十点，地点不变。",
            "把这段 API 文档翻译成中文",
            "不要写代码，写一封上线通知",
            "再短点",
            "换个事，查一下数据库死锁",
            "继续",
            "先实现脚本，再写营销文案",
        ] {
            assert!(
                cases.iter().any(|row| row.case.user_text == text),
                "missing {text}"
            );
        }
        for row in &cases {
            if row.case.family == "missing-history" {
                assert!(!row.case.allow_remote_classifier, "{}", row.case.id);
            }
        }
    }

    #[test]
    fn every_case_replays_deterministically_and_protections_hold() {
        let (fixture, cases) = dataset();
        for row in &cases {
            let first = Strategy::Legacy.evaluate(&Prepared::new(&fixture, &row.case));
            let second = Strategy::Legacy.evaluate(&Prepared::new(&fixture, &row.case));
            assert_eq!(first, second, "{}", row.case.id);
            if row.case.expected_error.is_some() || row.case.scenario.bound() {
                assert!(
                    first.correct(&row.case, &fixture.legacy),
                    "{}: {first:?}",
                    row.case.id
                );
            }
            if !row.case.allow_remote_classifier {
                assert!(!first.remote_estimate(&row.case));
            }
        }
    }

    #[test]
    fn legacy_defects_are_measured_not_repaired_or_hidden() {
        let (fixture, cases) = dataset();
        let capital = find(&cases, "C-B01");
        let outcome = Prepared::new(&fixture, capital).legacy();
        assert_eq!(outcome.matched_rule.as_deref(), Some("api-substring"));
        assert!(!outcome.correct(capital, &fixture.legacy));
        let missing = find(&cases, "H-M01");
        let outcome = Prepared::new(&fixture, missing).legacy();
        assert_eq!(outcome.source, Source::Default);
        assert!(!outcome.correct(missing, &fixture.legacy));
        assert!(!outcome.remote_estimate(missing));
        let reject = find(&cases, "H-U03");
        assert_eq!(
            Prepared::new(&fixture, reject).legacy().source,
            Source::NoMatchReject
        );
    }

    #[test]
    fn leakage_and_duplicate_ids_fail_closed() {
        let (fixture, cases) = dataset();
        let make = |split, id: &str, family: &str, source: &str, text: &str| {
            let mut case = cases[0].case.clone();
            case.id = id.into();
            case.family = family.into();
            case.source_id = source.into();
            case.user_text = text.into();
            LabeledCase { split, case }
        };
        for (second, expected) in [
            (
                make("holdout", "other", "f", "other", "另一个句子"),
                "task family",
            ),
            (
                make("holdout", "other", "other", "s", "另一个句子"),
                "source relabeled",
            ),
            (
                make("holdout", "other", "other", "other", "same text"),
                "same user text",
            ),
            (
                make("calibration", "same", "f", "s", "another"),
                "duplicate case id",
            ),
        ] {
            let first = make("calibration", "same", "f", "s", "Same   text");
            assert!(validate_cases(&[first, second], &fixture)
                .unwrap_err()
                .contains(expected));
        }
    }

    #[test]
    fn allowed_members_require_the_fixture_provider_too() {
        let (fixture, cases) = dataset();
        let mut case = cases[0].case.clone();
        case.expected_member = ExpectedMember::Allowed(vec!["gpt".into(), "gemini".into()]);
        let mut outcome = Outcome::new(
            Some(RouteMember {
                provider: "offline".into(),
                id: "gemini".into(),
            }),
            Some("rule".into()),
            None,
            false,
            false,
        );
        assert!(outcome.correct(&case, &fixture.legacy));
        outcome.member.as_mut().unwrap().provider = "outside".into();
        assert!(!outcome.correct(&case, &fixture.legacy));
    }

    #[test]
    fn cli_and_metric_edges_are_explicit() {
        assert_eq!(
            options(["--strategy", "hybrid_v1"].map(String::from))
                .unwrap()
                .unwrap()
                .1,
            Strategy::HybridV1
        );
        assert!(options(["--split", "train"].map(String::from)).is_err());
        assert!(options(["--split"].map(String::from)).is_err());
        for split in ["calibration", "holdout", "all"] {
            assert_eq!(
                options(["--split", split].map(String::from))
                    .unwrap()
                    .unwrap()
                    .0,
                split
            );
        }
        assert_eq!(ratio(0, 0), "0/0 (N/A)");
        assert_eq!(p95_rank(0), None);
        assert_eq!(p95_rank(1), Some(1));
        assert_eq!(p95_rank(20), Some(19));
        assert_eq!(p95_rank(21), Some(20));
    }
}
