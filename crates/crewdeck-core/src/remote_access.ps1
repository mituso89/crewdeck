$ErrorActionPreference = 'Stop'
$place = 'HKLM:\SOFTWARE\Policies\crewdeck'
try {
    if (-not (Test-Path -LiteralPath $place)) {
        'missing'
    } elseif ((Get-Item -LiteralPath $place).Property -notcontains 'RemoteAccess') {
        'missing'
    } else {
        $value = (Get-ItemProperty -LiteralPath $place -Name 'RemoteAccess').RemoteAccess
        if ($value -is [int]) { "$value" } else { 'other' }
    }
    exit 0
} catch {
    exit 42
}
