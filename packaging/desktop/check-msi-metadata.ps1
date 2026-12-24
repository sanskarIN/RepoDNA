# Read an MSI database without running or installing it. The Template Summary
# property (PID 7) binds the installer to its Windows processor architecture.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string] $Directory,
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string] $Version,
    [Parameter(Mandatory = $true)]
    [ValidateSet('x64', 'arm64')]
    [string] $Architecture
)

$ErrorActionPreference = 'Stop'

function Read-MsiProperty {
    param(
        [Parameter(Mandatory = $true)] $Database,
        [Parameter(Mandatory = $true)]
        [ValidateSet('ProductName', 'ProductVersion')]
        [string] $Name
    )

    $getRow = 'SELECT `Value` FROM `Property` WHERE `Property` = ''{0}''' -f $Name
    $view = $null
    $row = $null
    try {
        $view = $Database.GetType().InvokeMember('OpenView', 'InvokeMethod', $null, $Database, @($getRow))
        [void] $view.GetType().InvokeMember('Execute', 'InvokeMethod', $null, $view, @())
        $row = $view.GetType().InvokeMember('Fetch', 'InvokeMethod', $null, $view, @())
        if ($null -eq $row) {
            throw "Required MSI property is missing: $Name"
        }
        return [string] $row.GetType().InvokeMember('StringData', 'GetProperty', $null, $row, @(1))
    }
    finally {
        foreach ($reference in @($row, $view)) {
            if ($null -ne $reference) {
                [void] [Runtime.InteropServices.Marshal]::FinalReleaseComObject($reference)
            }
        }
    }
}

$installer = Join-Path $Directory "RepoDNA_${Version}_${Architecture}_en-US.msi"
if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) {
    throw "RepoDNA $Architecture MSI is missing: $installer"
}
$installer = (Resolve-Path -LiteralPath $installer).ProviderPath
$engine = $null
$summary = $null
$database = $null
try {
    $engine = New-Object -ComObject WindowsInstaller.Installer
    # A zero update count leaves the summary stream read-only.
    $summary = $engine.GetType().InvokeMember('SummaryInformation', 'GetProperty', $null, $engine, @($installer, 0))
    $template = [string] $summary.GetType().InvokeMember('Property', 'GetProperty', $null, $summary, @(7))
    $parts = $template.Split(';')
    if ($parts.Length -ne 2 -or $parts[0] -ine $Architecture) {
        throw "Invalid MSI architecture in $($installer): Template '$template' (expected '$Architecture' platform)"
    }

    # Windows Installer's database-open mode 0 is read-only.
    $database = $engine.GetType().InvokeMember('OpenDatabase', 'InvokeMethod', $null, $engine, @($installer, 0))
    $name = Read-MsiProperty -Database $database -Name ProductName
    $productVersion = Read-MsiProperty -Database $database -Name ProductVersion
    if ($name -cne 'RepoDNA' -or $productVersion -cne $Version) {
        throw "Invalid MSI identity in $($installer): '$name' version '$productVersion' (expected 'RepoDNA' version '$Version')"
    }
}
finally {
    foreach ($reference in @($database, $summary, $engine)) {
        if ($null -ne $reference) {
            [void] [Runtime.InteropServices.Marshal]::FinalReleaseComObject($reference)
        }
    }
}
Write-Host "Verified RepoDNA $Version $Architecture MSI product and architecture metadata: $installer"
