use super::*;
use router_core::config::{
    RoleBuiltinTemplate, RoleLocalEvidence, RouteGroupStrategy, RouteRoleConfig,
};

fn role(id: &str, target: RouteMember, template: RoleBuiltinTemplate) -> RouteRoleConfig {
    RouteRoleConfig {
        id: id.into(),
        name: format!("{id} responsibility"),
        description: Some("ROLE_DESCRIPTION_PRIVATE".into()),
        target,
        fallback_members: vec![],
        evidence: RoleLocalEvidence {
            builtin_template: Some(template),
            ..Default::default()
        },
        positive_examples: vec!["EXAMPLE_PRIVATE".into()],
        negative_examples: vec![],
    }
}
fn hybrid_config(address: SocketAddr, protocol: Protocol) -> Config {
    let mut cfg = config(address, protocol);
    let group = &mut cfg.route_groups[0];
    group.strategy = RouteGroupStrategy::HybridV1;
    group.rules.clear();
    group.member_responsibilities.clear();
    group.roles = vec![
        role(
            "engineering",
            member("p", "large"),
            RoleBuiltinTemplate::EngineeringAnalysis,
        ),
        role(
            "writing",
            member("p", "small"),
            RoleBuiltinTemplate::WritingTranslation,
        ),
        role(
            "light",
            member("pmsg", "native"),
            RoleBuiltinTemplate::GeneralLight,
        ),
    ];
    group.classifier.as_mut().unwrap().mode = ClassifierMode::BeforeRules;
    cfg.validate_structure().unwrap();
    cfg
}
fn select_reply(mock: &Mock, chosen: RouteMember) {
    mock.state.reply.lock().unwrap().text =
        json!({"status":"selected","member":chosen}).to_string();
}
fn input(inbound: PreviewInbound, text: &str) -> PreviewRouteInput {
    PreviewRouteInput {
        inbound: Some(inbound),
        requested_model: "route/work".into(),
        user_text: text.into(),
        ..Default::default()
    }
}
fn row(controller: &GatewayController) -> router_core::telemetry::RequestTelemetry {
    controller.telemetry().recent().into_iter().next().unwrap()
}
fn assert_hybrid_private(controller: &GatewayController) {
    assert_private(controller);
    let telemetry = serde_json::to_string(&controller.telemetry().recent()).unwrap();
    let logs = logs();
    let log_text = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    for marker in [
        "ROLE_DESCRIPTION_PRIVATE",
        "EXAMPLE_PRIVATE",
        "UPSTREAM_BODY_PRIVATE",
    ] {
        assert!(!telemetry.contains(marker));
        assert!(!log_text.contains(marker));
    }
}

#[tokio::test]
async fn hybrid_local_first_matches_preview_on_all_ingresses_even_before_rules() {
    let mock = Mock::new().await;
    let mut cfg = hybrid_config(mock.address, Protocol::Responses);
    cfg.route_groups[0].hard_rules = vec![RouteRule {
        id: "explicit".into(),
        name: "Explicit task".into(),
        match_mode: RouteMatchMode::Any,
        conditions: vec![RouteCondition::Keywords {
            keywords: vec!["force owner".into()],
        }],
        target: member("p", "large"),
        fallback_members: vec![],
    }];
    // Both match; priority and shadowed IDs come from the SAME local pass.
    let mut later = cfg.route_groups[0].hard_rules[0].clone();
    later.id = "later".into();
    later.target = member("p", "small");
    cfg.route_groups[0].hard_rules.push(later);
    let (controller, base) = start(cfg).await;
    for (path, inbound) in PATHS.into_iter().zip([
        PreviewInbound::Responses,
        PreviewInbound::Messages,
        PreviewInbound::Chat,
    ]) {
        for (text, expected, layer) in [
            ("force owner", "large", "hard_rule"),
            ("write a haiku about databases", "small", "local_role"),
            ("请实现一个数据库迁移脚本", "large", "local_role"),
        ] {
            let preview = controller.preview_route(&input(inbound, text));
            assert!(preview.ok, "{preview:?}");
            assert_eq!(preview.selected_model.as_deref(), Some(expected));
            if layer == "hard_rule" {
                assert_eq!(preview.shadowed_rules, Some(vec!["later".into()]));
            }
            let (status, reply) = send(&base, path, body_for(path, text)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {reply}");
            let row = row(&controller);
            assert_eq!(row.actual_model.as_deref(), Some(expected));
            assert_eq!(row.decision_layer.as_deref(), Some(layer));
            assert_eq!(row.classifier_invoked, Some(false));
            assert_eq!(row.used_fallback, Some(false));
            assert!(row.routing_duration_us.is_some());
            assert_eq!(row.audit.decision_layer, preview.decision_layer);
            assert_eq!(row.audit.matched_role, preview.matched_role);
        }
    }
    assert!(mock.classifier_calls().is_empty());
    assert_hybrid_private(&controller);
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn hybrid_remote_selected_and_abstention_are_single_attempt_on_both_wires() {
    for protocol in [Protocol::Responses, Protocol::Messages] {
        for abstain in [false, true] {
            let mock = Mock::new().await;
            select_reply(&mock, member("p", "large"));
            if abstain {
                mock.state.reply.lock().unwrap().text = json!({"status":"undecided"}).to_string();
            }
            let cfg = hybrid_config(mock.address, protocol);
            let (controller, base) = start(cfg).await;
            for path in PATHS {
                let preview = controller.preview_route(&input(PreviewInbound::Responses, PROMPT));
                assert_eq!(preview.pending_remote_classifier, Some(true));
                assert_eq!(preview.selected_model, None);
                assert_eq!(
                    preview.classifier_notice.as_deref(),
                    Some("真实请求将询问分类器")
                );
                let (status, reply) = send(&base, path, body_for(path, PROMPT)).await;
                assert_eq!(status, StatusCode::OK, "{reply}");
                let row = row(&controller);
                assert_eq!(row.classifier_invoked, Some(true));
                assert_eq!(
                    row.actual_model.as_deref(),
                    Some(if abstain { "small" } else { "large" })
                );
                if abstain {
                    assert_eq!(row.reason_code, "group:work:unrecognized_default");
                }
            }
            assert_eq!(mock.classifier_calls().len(), 3);
            assert_eq!(mock.task_models().len(), 3);
            assert_hybrid_private(&controller);
            controller.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn hybrid_payload_contains_only_eligible_members_and_truncated_latest_text() {
    for protocol in [Protocol::Responses, Protocol::Messages] {
        for include in [false, true] {
            let mock = Mock::new().await;
            let mut cfg = hybrid_config(mock.address, protocol);
            cfg.route_groups[0]
                .classifier
                .as_mut()
                .unwrap()
                .include_member_responsibilities = include;
            // Ineligible owner remains in local roles, but NEVER in remote whitelist.
            cfg.models[1].max_output_tokens = 32;
            select_reply(&mock, member("p", "small"));
            let (controller, base) = start(cfg).await;
            let latest = format!("{PROMPT}{}TRUNCATED_PRIVATE", "译🦀".repeat(130));
            let body = json!({"model":"route/work", "instructions":"SYSTEM_PRIVATE", "input":[
                {"role":"user","content":"HISTORY_PRIVATE"}, {"role":"assistant","content":"prior"},
                {"role":"user","content":latest}],
                "tools":[{"type":"function","name":"TOOLS_PRIVATE","parameters":{"type":"object","properties":{}}}]});
            let (status, reply) = send(&base, PATHS[0], body).await;
            assert_eq!(status, StatusCode::OK, "{reply}");
            let calls = mock.classifier_calls();
            assert_eq!(calls.len(), 1);
            let call = &calls[0];
            let prompt = if protocol == Protocol::Responses {
                &call.body["input"]
            } else {
                &call.body["messages"][0]["content"]
            };
            let payload: Value = serde_json::from_str(prompt.as_str().unwrap()).unwrap();
            assert_eq!(payload.as_object().unwrap().len(), 2);
            assert_eq!(
                payload["latest_user_text"],
                latest.chars().take(200).collect::<String>()
            );
            assert_eq!(payload["members"].as_array().unwrap().len(), 1);
            assert_eq!(payload["members"][0]["id"], "small");
            assert_eq!(
                payload["members"][0].get("responsibilities").is_some(),
                include
            );
            let wire = call.body.to_string();
            for marker in [
                "HISTORY_PRIVATE",
                "SYSTEM_PRIVATE",
                "TOOLS_PRIVATE",
                "TRUNCATED_PRIVATE",
                "EXAMPLE_PRIVATE",
                "GROUP_DESCRIPTION_NOT_SENT",
            ] {
                assert!(!wire.contains(marker), "{marker}");
            }
            assert_hybrid_private(&controller);
            controller.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn hybrid_invalid_remote_results_obey_error_and_no_match_policies_without_retry() {
    let replies = vec![
        Reply {
            text: RAW.into(),
            ..Reply::default()
        },
        Reply {
            text: json!({"status":"selected","member":member("p","invented")}).to_string(),
            ..Reply::default()
        },
        Reply {
            text: json!({"status":"selected","member":member("pmsg","native")}).to_string(),
            ..Reply::default()
        },
        Reply {
            text: json!({"status":"selected","member":member("p","large"),"extra":RAW}).to_string(),
            ..Reply::default()
        },
        Reply {
            text: json!({"status":"undecided","extra":RAW}).to_string(),
            ..Reply::default()
        },
        Reply {
            text: json!({"status":"undecided","member":member("p","large")}).to_string(),
            ..Reply::default()
        },
        Reply {
            text: format!("```json\n{}\n```", json!({"status":"undecided"})),
            ..Reply::default()
        },
        Reply {
            status: StatusCode::TOO_MANY_REQUESTS,
            ..Reply::default()
        },
        Reply {
            delay: Duration::from_millis(800),
            ..Reply::default()
        },
    ];
    for (index, reply) in replies.into_iter().enumerate() {
        for policy in [
            ClassifierFallback::Reject,
            ClassifierFallback::FallbackToRulesOrDefault,
        ] {
            for no_match in [RouteNoMatch::Default, RouteNoMatch::Reject] {
                let mock = Mock::new().await;
                *mock.state.reply.lock().unwrap() = reply.clone();
                let mut cfg = hybrid_config(mock.address, Protocol::Responses);
                let c = cfg.route_groups[0].classifier.as_mut().unwrap();
                c.on_error = policy;
                c.timeout_ms = 500;
                cfg.route_groups[0].on_no_match = no_match;
                let (controller, base) = start(cfg).await;
                let (status, reply) = send(&base, PATHS[0], body_for(PATHS[0], PROMPT)).await;
                if policy == ClassifierFallback::Reject {
                    assert_eq!(
                        reply["error"]["code"], "classifier_failed",
                        "case {index}: {reply}"
                    );
                } else if no_match == RouteNoMatch::Reject {
                    assert_eq!(
                        reply["error"]["code"], "no_qualified_candidate",
                        "case {index}: {reply}"
                    );
                } else {
                    assert_eq!(status, StatusCode::OK, "case {index}: {reply}");
                }
                assert_eq!(mock.classifier_calls().len(), 1);
                assert_eq!(
                    mock.task_models().len(),
                    usize::from(
                        policy != ClassifierFallback::Reject && no_match == RouteNoMatch::Default
                    )
                );
                assert_eq!(row(&controller).classifier_invoked, Some(true));
                assert_hybrid_private(&controller);
                controller.stop().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn hybrid_unavailable_owner_only_uses_explicit_authorized_fallback() {
    for hard_rule in [false, true] {
        for allow in [false, true] {
            for listed in [false, true] {
                let mock = Mock::new().await;
                let mut cfg = hybrid_config(mock.address, Protocol::Responses);
                cfg.models[1].max_output_tokens = 32;
                cfg.route_groups[0].allow_member_fallback = allow;
                let fallbacks = if listed {
                    vec![member("p", "small")]
                } else {
                    vec![]
                };
                if hard_rule {
                    cfg.route_groups[0].hard_rules = vec![RouteRule {
                        id: "owner".into(),
                        name: "Owner".into(),
                        match_mode: RouteMatchMode::Any,
                        conditions: vec![RouteCondition::Keywords {
                            keywords: vec!["implement".into()],
                        }],
                        target: member("p", "large"),
                        fallback_members: fallbacks,
                    }];
                } else {
                    cfg.route_groups[0].roles[0].fallback_members = fallbacks;
                }
                let (controller, base) = start(cfg).await;
                let (status, reply) = send(
                    &base,
                    PATHS[0],
                    body_for(PATHS[0], "implement a database migration script"),
                )
                .await;
                if allow && listed {
                    assert_eq!(status, StatusCode::OK, "{reply}");
                    assert_eq!(mock.task_models(), vec!["small"]);
                    assert_eq!(row(&controller).used_fallback, Some(true));
                } else {
                    assert_eq!(reply["error"]["code"], "context_limit", "{reply}");
                    assert!(reply["error"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("p/large"));
                    assert!(mock.task_models().is_empty());
                }
                assert!(mock.classifier_calls().is_empty());
                controller.stop().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn hybrid_missing_history_and_independent_clients_never_borrow_another_request() {
    let mock = Mock::new().await;
    let mut cfg = hybrid_config(mock.address, Protocol::Responses);
    cfg.route_groups[0].on_no_match = RouteNoMatch::Reject;
    let (controller, base) = start(cfg).await;
    let (status, _) = send(&base, PATHS[0], body_for(PATHS[0], "write a haiku")).await;
    assert_eq!(status, StatusCode::OK);
    // Distinct HTTP clients; there is deliberately no shared conversation ID.
    for text in ["继续", "继续", "再短点"] {
        let (status, reply) = send(&base, PATHS[0], body_for(PATHS[0], text)).await;
        assert!(!status.is_success());
        assert_eq!(reply["error"]["code"], "no_qualified_candidate");
    }
    let body = json!({"model":"route/work","input":[{"role":"user","content":"write a haiku"},
        {"role":"assistant","content":"prior"},{"role":"user","content":"再短点"}]});
    assert_eq!(send(&base, PATHS[0], body).await.0, StatusCode::OK);
    assert_eq!(mock.task_models(), vec!["small", "small"]);
    assert!(mock.classifier_calls().is_empty());
    controller.stop().await.unwrap();
}

#[tokio::test]
async fn hybrid_protection_rejects_disabled_no_eligible_and_unestimable_before_classifier() {
    for scenario in ["disabled", "none", "unestimable"] {
        let mock = Mock::new().await;
        let mut cfg = hybrid_config(mock.address, Protocol::Responses);
        let mut body = body_for(PATHS[0], PROMPT);
        if scenario == "disabled" {
            cfg.route_groups[0].enabled = false;
        }
        if scenario == "none" {
            for m in &mut cfg.models {
                if m.id != "judge" {
                    m.max_output_tokens = 32;
                }
            }
        }
        if scenario == "unestimable" {
            cfg.routing.max_request_cost_usd = Some(1.0);
            body["input"] = json!([{"role":"user","content":[{"type":"input_text","text":PROMPT},
                {"type":"input_file","file_data":"data:application/pdf;base64,AA=="}]}]);
        }
        let (controller, base) = start(cfg).await;
        let (status, reply) = send(&base, PATHS[0], body).await;
        assert!(!status.is_success(), "{scenario}: {reply}");
        assert_eq!(
            reply["error"]["code"],
            if scenario == "unestimable" {
                "budget_unestimable"
            } else {
                "no_qualified_candidate"
            }
        );
        assert!(mock.classifier_calls().is_empty());
        assert!(mock.task_models().is_empty());
        assert_eq!(
            row(&controller).decision_layer.as_deref(),
            Some("protection")
        );
        controller.stop().await.unwrap();
    }
}

fn price(cfg: &mut Config, model: &str, input: f64, output: f64) {
    let model = cfg.models.iter_mut().find(|m| m.id == model).unwrap();
    model.input_price_per_million_usd = Some(input);
    model.output_price_per_million_usd = Some(output);
}

#[tokio::test]
async fn hybrid_classifier_budget_gate_and_residual_budget_are_shared_with_preview() {
    for scenario in [
        "missing",
        "exceeded",
        "residual",
        "default_residual",
        "default_fallback",
    ] {
        let mock = Mock::new().await;
        let mut cfg = hybrid_config(mock.address, Protocol::Responses);
        for m in &mut cfg.models {
            m.input_price_per_million_usd = Some(1.0);
            m.output_price_per_million_usd = Some(1.0);
        }
        price(&mut cfg, "judge", 0.0, 1.0); // exactly $0.000128 reserved
        price(&mut cfg, "large", 0.0, 3.0); // $0.000384, fits alone, NOT after judge
        price(&mut cfg, "small", 0.0, 1.0); // $0.000128; combined fits
        cfg.routing.max_request_cost_usd = Some(0.00045);
        cfg.route_groups[0].allow_member_fallback = true;
        cfg.route_groups[0].default_fallbacks = vec![member("p", "large")];
        match scenario {
            "missing" => {
                cfg.models
                    .iter_mut()
                    .find(|m| m.id == "judge")
                    .unwrap()
                    .output_price_per_million_usd = None;
            }
            "exceeded" => price(&mut cfg, "judge", 0.0, 10.0),
            "residual" => select_reply(&mock, member("p", "large")),
            "default_residual" | "default_fallback" => {
                cfg.route_groups[0].default_member = member("p", "large");
                cfg.route_groups[0].default_fallbacks = if scenario == "default_fallback" {
                    vec![member("p", "small")]
                } else {
                    vec![]
                };
                mock.state.reply.lock().unwrap().text = json!({"status":"undecided"}).to_string();
            }
            _ => unreachable!(),
        }
        let (controller, base) = start(cfg).await;
        let preview = controller.preview_route(&input(PreviewInbound::Responses, PROMPT));
        let (status, reply) = send(&base, PATHS[0], body_for(PATHS[0], PROMPT)).await;
        match scenario {
            "missing" | "exceeded" => {
                assert_eq!(status, StatusCode::OK, "{scenario}: {reply}");
                assert_eq!(preview.pending_remote_classifier, Some(false));
                let reason = if scenario == "missing" {
                    "classifier_skipped_budget_unestimable"
                } else {
                    "classifier_skipped_budget_exceeded"
                };
                assert_eq!(preview.decision_reason.as_deref(), Some(reason));
                assert_eq!(row(&controller).decision_reason.as_deref(), Some(reason));
                assert!(mock.classifier_calls().is_empty());
                assert_eq!(mock.task_models(), vec!["small"]);
            }
            "residual" | "default_residual" => {
                assert_eq!(preview.pending_remote_classifier, Some(true));
                assert_eq!(mock.classifier_calls().len(), 1);
                assert_eq!(
                    reply["error"]["code"],
                    if scenario == "residual" {
                        "classifier_failed"
                    } else {
                        "budget_limit"
                    }
                );
                assert!(mock.task_models().is_empty());
                if scenario == "residual" {
                    let payload: Value = serde_json::from_str(
                        mock.classifier_calls()[0].body["input"].as_str().unwrap(),
                    )
                    .unwrap();
                    assert!(!payload["members"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|m| m["id"] == "large"));
                }
            }
            _ => {
                assert_eq!(status, StatusCode::OK, "{reply}");
                assert_eq!(mock.task_models(), vec!["small"]);
                assert_eq!(row(&controller).used_fallback, Some(true));
            }
        }
        assert_hybrid_private(&controller);
        controller.stop().await.unwrap();
    }
}

#[tokio::test]
async fn hybrid_affinity_keeps_owner_and_failed_bindings_never_call_classifier() {
    for scenario in [
        "reuse", "missing", "conflict", "outside", "protocol", "expired",
    ] {
        let mock = Mock::new().await;
        let mut cfg = hybrid_config(mock.address, Protocol::Responses);
        cfg.routing.affinity_ttl_secs = 1;
        cfg.route_groups[0].classifier.as_mut().unwrap().enabled = false;
        let (controller, base) = start(cfg).await;
        let (_, first) = send(&base, PATHS[0], body_for(PATHS[0], "write a haiku")).await;
        let (_, second) = send(&base, PATHS[0], body_for(PATHS[0], "bind-tool")).await;
        let mut cfg = controller.config_snapshot();
        cfg.route_groups[0].classifier.as_mut().unwrap().enabled = true;
        if scenario == "outside" {
            cfg.route_groups[0].members.retain(|m| m.id != "small");
            cfg.route_groups[0].default_member = member("p", "large");
            cfg.route_groups[0].roles.retain(|r| r.target.id != "small");
        }
        if scenario == "protocol" {
            cfg.providers
                .iter_mut()
                .find(|p| p.name == "p")
                .unwrap()
                .protocol = Protocol::Messages;
        }
        if scenario == "conflict" {
            // Create a tool binding to a different owner without changing affinity storage.
            cfg.route_groups[0].default_member = member("p", "large");
            cfg.route_groups[0].classifier.as_mut().unwrap().enabled = false;
            controller
                .reload_config(cfg.clone(), &secrets())
                .await
                .unwrap();
            let _ = send(&base, PATHS[0], body_for(PATHS[0], "bind-tool")).await;
            cfg.route_groups[0].classifier.as_mut().unwrap().enabled = true;
        }
        controller.reload_config(cfg, &secrets()).await.unwrap();
        if scenario == "expired" {
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
        let (path, body) = if scenario == "protocol" {
            (
                PATHS[1],
                json!({"model":"route/work","max_tokens":128,"messages":[
                {"role":"assistant","content":[{"type":"tool_use","id":"bound-tool","name":"local_tool","input":{}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"bound-tool","content":"done"}]}]}),
            )
        } else {
            let mut body =
                json!({"model":"route/work","previous_response_id":first["id"],"input":PROMPT});
            if scenario == "missing" {
                body["previous_response_id"] = json!("missing-local-state");
            }
            if scenario == "conflict" {
                body["input"] =
                    json!([{"type":"function_call_output","call_id":"bound-tool","output":"done"}]);
            }
            (PATHS[0], body)
        };
        let before = mock.task_models().len();
        let (status, reply) = send(&base, path, body).await;
        if scenario == "reuse" {
            assert_eq!(status, StatusCode::OK, "{reply}");
            assert_eq!(row(&controller).actual_model.as_deref(), Some("small"));
            assert_eq!(
                row(&controller).decision_reason.as_deref(),
                Some("binding_reused")
            );
        } else {
            assert!(!status.is_success(), "{scenario}: {reply}; prior {second}");
            assert_eq!(mock.task_models().len(), before);
        }
        assert!(mock.classifier_calls().is_empty(), "{scenario}");
        controller.stop().await.unwrap();
    }
}

#[test]
fn hybrid_audit_is_optional_and_flat_for_older_serialized_records() {
    let old = json!({"kind":"NoQualifiedCandidate","message":"no target","route_group":null,"matched_rule":null,"selected_member":null});
    let error: router_core::routing::RouteError = serde_json::from_value(old).unwrap();
    assert_eq!(error.classifier_invoked, None);
    let value = serde_json::to_value(error).unwrap();
    assert!(value.get("audit").is_none());
    assert!(value.get("classifier_invoked").is_none());
}
