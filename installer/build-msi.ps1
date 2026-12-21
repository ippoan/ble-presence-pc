# ble-presence-host.msi を作る (installer/ble-presence.wxs + 拡張のフォルダから作る部品)。CI の windows job から呼ぶ。
# 要るもの: dotnet tool の wix 5.0.2 と WixToolset.UI.wixext / WixToolset.Util.wixext 5.0.2 (CI が入れる)。
#   pwsh installer/build-msi.ps1 -Version 0.0.1 -Exe target/release/ble-presence-host.exe -Extension dist/extension -Out dist/ble-presence-host.msi
# -Extension は拡張のフォルダ (テストを除いたもの)。手本は alc-cam の scripts/build-msi.ps1
param([Parameter(Mandatory)][string]$Version, [Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Extension,
    [Parameter(Mandatory)][string]$Out)

$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
$work = Join-Path ([IO.Path]::GetTempPath()) "ble-presence-msi-$PID"
Remove-Item -Recurse -Force -Path $work -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $work | Out-Null

# native messaging の manifest。Chrome は BOM 付きを読めない。Windows では path を manifest の場所からの相対で書ける
$manifest = [ordered]@{
    name            = 'org.ippoan.ble_presence'
    description     = 'ble-presence: BLE でスマホの近接を確かめる'
    path            = 'ble-presence-host.exe'
    type            = 'stdio'
    allowed_origins = @('chrome-extension://lianbigglihkamponggnblemkpjfdomp/')
}
$json = Join-Path $work 'org.ippoan.ble_presence.json'
[IO.File]::WriteAllText($json, ($manifest | ConvertTo-Json), $utf8)

# 拡張のフォルダごとに部品を 1 つ (perUser なので KeyPath は HKCU の値)
$root = (Resolve-Path $Extension).Path
$esc = { param($s) [Security.SecurityElement]::Escape($s) }
$dirs = @($root) + @(Get-ChildItem -Recurse -Directory -Path $root | ForEach-Object FullName)
$ids = @{}
foreach ($d in $dirs) {
    $rel = [IO.Path]::GetRelativePath($root, $d).Replace('\', '/')
    $ids[$d] = if ($rel -eq '.') { 'EXTDIR' } else { 'Ext_' + ($rel -replace '[^A-Za-z0-9]', '_') }
}
function Tree([string]$d) {
    # いちばん上は入れる先の名前 (extension) にする
    $name = if ($d -eq $root) { 'extension' } else { Split-Path -Leaf $d }
    $kids = (Get-ChildItem -Directory -Path $d | ForEach-Object { Tree $_.FullName }) -join ''
    "<Directory Id=`"$($ids[$d])`" Name=`"$(& $esc $name)`">$kids</Directory>"
}
# HKCU の KeyPath の部品は WiX が GUID を自動で決めないので、フォルダの相対パスから決まる GUID にする (版をまたいで同じ)
$md5 = [Security.Cryptography.MD5]::Create()
$comps = foreach ($d in $dirs) {
    $id = $ids[$d]
    $rel = [IO.Path]::GetRelativePath($root, $d).Replace('\', '/')
    $guid = [guid]::new($md5.ComputeHash([Text.Encoding]::UTF8.GetBytes("ble-presence/extension/$rel"))).ToString().ToUpper()
    $files = (Get-ChildItem -File -Path $d | ForEach-Object { "<File Source=`"$(& $esc $_.FullName)`" />" }) -join ''
    "<Component Id=`"C_$id`" Directory=`"$id`" Guid=`"$guid`">" +
    "<RegistryValue Root=`"HKCU`" Key=`"Software\ippoan\ble-presence\Installed`" Name=`"extension:$(& $esc $rel)`" Type=`"integer`" Value=`"1`" KeyPath=`"yes`" />" +
    "<RemoveFolder Id=`"R_$id`" On=`"uninstall`" />$files</Component>"
}
$ext = Join-Path $work 'extension.wxs'
$wxs = "<Wix xmlns=`"http://wixtoolset.org/schemas/v4/wxs`"><Fragment><DirectoryRef Id=`"INSTALLFOLDER`">$(Tree $root)</DirectoryRef>" +
    "<ComponentGroup Id=`"Extension`">$($comps -join '')</ComponentGroup></Fragment></Wix>"
[IO.File]::WriteAllText($ext, $wxs, $utf8)

New-Item -ItemType Directory -Force -Path (Split-Path -Parent ([IO.Path]::GetFullPath($Out))) | Out-Null
wix build -arch x64 -culture ja-JP -ext WixToolset.UI.wixext -ext WixToolset.Util.wixext `
    -d "Version=$Version" -d "HostExe=$((Resolve-Path $Exe).Path)" -d "HostManifest=$json" `
    (Join-Path $PSScriptRoot 'ble-presence.wxs') $ext -o $Out
if ($LASTEXITCODE) { throw "wix build が失敗しました ($LASTEXITCODE)" }
Remove-Item -Recurse -Force -Path $work -ErrorAction SilentlyContinue
