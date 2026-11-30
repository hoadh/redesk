# Self-hosted Win11 lab runner setup (idempotent). Runs before Win11 e2e jobs.
# Least privilege: the runner service account is a standard user; this script only
# checks prerequisites and exports lab endpoints. Lab credentials come from the runner's
# local machine environment (set once by the lab admin), never from the repository.
$ErrorActionPreference = 'Stop'

$build = [Environment]::OSVersion.Version.Build
if ($build -lt 22000) { throw "Win11 lab runner required (found build $build)" }

foreach ($name in 'REDESK_LAB_RDP_HOST', 'REDESK_LAB_RDP_USER', 'REDESK_LAB_RDP_PASSWORD') {
    if (-not [Environment]::GetEnvironmentVariable($name, 'Machine')) {
        throw "Missing machine env var $name (see docs/how-to/set-up-windows-test-lab.md)"
    }
}

# Expose lab endpoints to later steps without echoing secrets.
$hostName = [Environment]::GetEnvironmentVariable('REDESK_LAB_RDP_HOST', 'Machine')
"REDESK_LAB_RDP_HOST=$hostName" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding utf8
if (-not (Test-NetConnection -ComputerName $hostName -Port 3389 -InformationLevel Quiet)) {
    throw "Lab RDP target ${hostName}:3389 unreachable"
}
Write-Output "win11-lab ready (build $build, target $hostName)"
