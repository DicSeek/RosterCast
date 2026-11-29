$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$run = Join-Path ([IO.Path]::GetTempPath()) ('mr-route-fixes-' + [Guid]::NewGuid().ToString('N'))
$data = Join-Path $run 'data'
$testHome = Join-Path $run 'home'
New-Item -ItemType Directory $data,$testHome | Out-Null
# Read metadata and hashes only; never read or write real credential contents.
$realHome = $env:USERPROFILE
$watched = @(
 (Join-Path $realHome '.claude'), (Join-Path $realHome '.codex'),
 (Join-Path $realHome '.antigravity'), (Join-Path $realHome '.gemini\antigravity'),
 (Join-Path $realHome '.config\opencode'),
 (Join-Path $env:APPDATA 'opencode'), (Join-Path $env:APPDATA 'model-router'),
 (Join-Path $env:LOCALAPPDATA 'Claude-3p')
)
function Snapshot {
 $result = @()
 foreach ($dir in $watched) {
  $result += [ordered]@{ path=$dir; exists=(Test-Path -LiteralPath $dir); directory=$true }
  if (Test-Path -LiteralPath $dir) {
   # Exclude session/cache histories: they are not client configuration and this
   # very coding session appends to them. Inspect all configuration-file types.
   $files = Get-ChildItem -LiteralPath $dir -File -Recurse -ErrorAction Stop | Where-Object {
    $_.Extension -in @('.json','.toml','.yaml','.yml','.jsonc') -and
    $_.FullName -notmatch '\\(projects|transcripts|cache|debug|telemetry|todos|tasks|backups|plugins|file-history|session-env)\\'
   } | Sort-Object FullName
   foreach ($file in $files) {
    $result += [ordered]@{ path=$file.FullName; size=$file.Length; modified=$file.LastWriteTimeUtc.Ticks; sha256=(Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash }
   }
  }
 }
 return $result
}
$before = Snapshot
$before | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot 'real-before.json')
$config = [IO.File]::ReadAllText((Join-Path $root 'crates\router-core\examples\mock.toml'))
$config = $config.Replace('127.0.0.1:8787','127.0.0.1:0').Replace('token_env = "ROUTER_LOCAL_TOKEN"', 'token_env = "MR_FIXES_LOCAL_TOKEN"' + "`ntoken_source = `"env`"").Replace('api_key_env = "MOCK_UPSTREAM_KEY"', 'api_key_env = "MR_FIXES_UPSTREAM_KEY"' + "`nsecret_source = `"env`"")
[IO.File]::WriteAllText((Join-Path $data 'config.toml'), $config, (New-Object Text.UTF8Encoding $false))
[IO.File]::WriteAllText((Join-Path $data 'desktop-settings.json'), '{"close_to_tray":false,"theme":"light","autostart_gateway":false}', (New-Object Text.UTF8Encoding $false))
$env:MODEL_ROUTER_HOME = $testHome
$env:MODEL_ROUTER_DATA_DIR = $data
$env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $run 'webview'
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-address=127.0.0.1 --remote-debugging-port=19230'
$env:MR_FIXES_LOCAL_TOKEN = [Guid]::NewGuid().ToString('N')
$env:MR_FIXES_UPSTREAM_KEY = [Guid]::NewGuid().ToString('N')
$app = $null
try {
 $exe = Join-Path $root 'target\release\router-desktop.exe'
 $app = Start-Process -FilePath $exe -WorkingDirectory $root -PassThru
 [ordered]@{ run=$run; data=$data; home=$testHome; pid=$app.Id; executable=$exe; cdp='http://127.0.0.1:19230'; build='release-embedded'; sha256=(Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash } | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot 'session.json')
 Write-Host ('Isolated Release PID: ' + $app.Id)
 Write-Host ('Temporary directory: ' + $run)
 if (-not $app.WaitForExit(600000)) {
  Stop-Process -Id $app.Id
  $app.WaitForExit()
  Write-Host 'Closed only the isolated acceptance process after 180 seconds.'
 }
} finally {
 if ($null -ne $app -and -not $app.HasExited) { Stop-Process -Id $app.Id }
 $after = Snapshot
 $after | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot 'real-after.json')
 $beforeJson = ConvertTo-Json -InputObject @($before) -Depth 5 -Compress
 $afterJson = ConvertTo-Json -InputObject @($after) -Depth 5 -Compress
 $unchanged = $beforeJson -ceq $afterJson
 [ordered]@{ watched_directories=$watched.Count; configuration_files=($before.Count-$watched.Count); unchanged=$unchanged } | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $PSScriptRoot 'real-comparison.json')
 Write-Host ('Real configuration metadata and hashes unchanged: ' + $unchanged)
 if (-not $unchanged) { throw 'Real configuration changed during acceptance; no restoration attempted.' }
}
