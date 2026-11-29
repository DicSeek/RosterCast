param([int]$DebugPort = 19223, [string]$MockUrl = 'http://127.0.0.1:18787/v1', [string]$ExistingRun = '')
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$run = if ($ExistingRun) { (Resolve-Path -LiteralPath $ExistingRun).Path } else { Join-Path ([IO.Path]::GetTempPath()) ('model-router-ai-gui-' + [Guid]::NewGuid().ToString('N')) }
if ($ExistingRun -and -not (Test-Path -LiteralPath (Join-Path $run 'data\config.toml'))) { throw 'Existing isolated configuration not found' }
$data = Join-Path $run 'data'
$testHome = Join-Path $run 'home'
New-Item -ItemType Directory -Force $data,$testHome | Out-Null
$paths = @(
 (Join-Path $env:APPDATA 'model-router\config.toml'),
 (Join-Path $env:APPDATA 'model-router\desktop-settings.json'),
 (Join-Path $env:USERPROFILE '.claude\settings.json'),
 (Join-Path $env:USERPROFILE '.codex\config.toml'),
 (Join-Path $env:USERPROFILE '.antigravity\settings.json'),
 (Join-Path $env:USERPROFILE '.config\opencode\opencode.json'),
 (Join-Path $env:LOCALAPPDATA 'Claude-3p\claude_desktop_config.json'),
 (Join-Path $env:LOCALAPPDATA 'Claude-3p\configLibrary\_meta.json')
)
function Snapshot {
 $result = @()
 foreach ($p in $paths) {
  if (Test-Path -LiteralPath $p) { $f = Get-Item -LiteralPath $p; $result += @{ path=$p; exists=$true; size=$f.Length; modified=$f.LastWriteTimeUtc.Ticks; sha256=(Get-FileHash -Algorithm SHA256 -LiteralPath $p).Hash } }
  else { $result += @{ path=$p; exists=$false } }
 }
 return $result
}
$before = Snapshot
$before | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot ('real-config-before-' + $DebugPort + '.json'))
$config = Get-Content -Raw -LiteralPath (Join-Path $root 'crates\router-core\examples\mock.toml')
$config = $config.Replace('http://127.0.0.1:18787/v1', $MockUrl).Replace('127.0.0.1:8787','127.0.0.1:0').Replace('token_env = "ROUTER_LOCAL_TOKEN"','token_env = "MR_GUI_ISOLATED_TOKEN"' + "`ntoken_source = `"env`"").Replace('api_key_env = "MOCK_UPSTREAM_KEY"','api_key_env = "MR_GUI_ISOLATED_KEY"' + "`nsecret_source = `"env`"")
if (-not $ExistingRun) {
 [IO.File]::WriteAllText((Join-Path $data 'config.toml'), $config, (New-Object Text.UTF8Encoding $false))
 [IO.File]::WriteAllText((Join-Path $data 'desktop-settings.json'), '{"close_to_tray":false,"theme":"light","autostart_gateway":false}', (New-Object Text.UTF8Encoding $false))
}
$env:MODEL_ROUTER_DATA_DIR = $data
$env:MODEL_ROUTER_HOME = $testHome
$env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $run 'webview'
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-address=127.0.0.1 --remote-debugging-port=' + $DebugPort
$env:MR_GUI_ISOLATED_TOKEN = 'isolated-gui-local-test'
$env:MR_GUI_ISOLATED_KEY = 'mock-upstream-demo-key'
# These names are used by the built-in offline mock config. Only this child inherits them.
$env:ROUTER_LOCAL_TOKEN = 'demo-local-token'
$env:MOCK_UPSTREAM_KEY = 'mock-upstream-demo-key'
$app = $null
try {
 $app = Start-Process -FilePath (Join-Path $root 'target\debug\router-desktop.exe') -WorkingDirectory $root -PassThru
 @{ run=$run; data=$data; home=$testHome; pid=$app.Id; executable=(Join-Path $root 'target\debug\router-desktop.exe'); build='debug-custom-protocol-embedded-assets'; cdp=('http://127.0.0.1:' + $DebugPort) } | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot ('session-' + $DebugPort + '.json'))
 Write-Host ('Isolated native app PID: ' + $app.Id)
 Write-Host ('Temporary run directory: ' + $run)
 $app.WaitForExit()
} finally {
 if ($null -ne $app -and -not $app.HasExited) { Stop-Process -Id $app.Id -ErrorAction SilentlyContinue }
 $after = Snapshot
 $after | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot ('real-config-after-' + $DebugPort + '.json'))
 $unchanged = $true
 for ($i=0; $i -lt $before.Count; $i++) {
  foreach ($key in @('path','exists','size','modified','sha256')) {
   if ($before[$i][$key] -ne $after[$i][$key]) { $unchanged = $false }
  }
 }
 @{ checked=$paths.Count; unchanged=$unchanged } | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot ('real-config-comparison-' + $DebugPort + '.json'))
 Write-Host ('Real configuration metadata unchanged: ' + $unchanged)
}
