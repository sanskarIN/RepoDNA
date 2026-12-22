param(
  [Parameter(Mandatory = $true)][string]$ArchivePath,
  [Parameter(Mandatory = $true)][string]$Member
)
$ErrorActionPreference = 'Stop'
if ($Member -cnotmatch '^[A-Za-z0-9][A-Za-z0-9._-]*/repodna\.exe$') {
  throw 'Expected a fixed RepoDNA executable member path.'
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($ArchivePath)
try {
  $matches = @($zip.Entries | Where-Object {
    [string]::Equals($_.FullName.Replace('\','/'), $Member, [StringComparison]::OrdinalIgnoreCase)
  })
  if ($matches.Count -ne 1 -or
      ![string]::Equals($matches[0].FullName, $Member, [StringComparison]::Ordinal)) {
    throw 'Expected exactly one ZIP entry with the exact executable path.'
  }
  $entry = $matches[0]
  $attributes = $entry.ExternalAttributes
  $fileType = ($attributes -shr 16) -band 0xF000
  if (($attributes -band 0x410) -or ($fileType -ne 0 -and $fileType -ne 0x8000) -or
      $entry.Length -le 0 -or $entry.Length -gt 128MB) {
    throw 'The expected ZIP entry is not a nonempty bounded regular file.'
  }
  $inputStream = $entry.Open()
  try {
    $outputStream = [Console]::OpenStandardOutput()
    $buffer = [byte[]]::new(65536)
    [long]$observed = 0
    [long]$expected = $entry.Length
    while (($count = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
      if ($count -gt ($expected - $observed) -or $count -gt (128MB - $observed)) {
        throw 'ZIP entry exceeded its declared or maximum executable size.'
      }
      $outputStream.Write($buffer, 0, $count)
      $observed += $count
    }
    if ($observed -le 0 -or $observed -ne $expected) {
      throw 'ZIP entry ended before the declared executable size.'
    }
    $outputStream.Flush()
  } finally {
    $inputStream.Dispose()
  }
} finally {
  $zip.Dispose()
}
