# Builds THIRD-PARTY-LICENSES.txt from the license files shipped with each Rust crate.
param([string]$Project, [string]$Out)
$env:Path += ";$env:USERPROFILE\.cargo\bin"
Push-Location $Project
$meta = cargo metadata --format-version 1 --filter-platform x86_64-pc-windows-msvc 2>$null | ConvertFrom-Json
Pop-Location

# Only crates that actually end up in the Windows build (resolve graph from the root).
$nodes = @{}; foreach ($n in $meta.resolve.nodes) { $nodes[$n.id] = $n }
$keep = @{}; $stack = New-Object System.Collections.Stack; $stack.Push($meta.resolve.root)
while ($stack.Count) {
    $id = $stack.Pop(); if ($keep[$id]) { continue }; $keep[$id] = $true
    foreach ($d in $nodes[$id].deps) {
        $normal = $d.dep_kinds | Where-Object { -not $_.kind -or $_.kind -eq 'normal' }
        if ($normal) { $stack.Push($d.pkg) }
    }
}
$pkgs = $meta.packages | Where-Object { $keep[$_.id] -and $_.name -ne 'skyquell' } | Sort-Object name, version

$groups = [ordered]@{}   # license text -> list of crates
$missing = @()
foreach ($p in $pkgs) {
    $dir = Split-Path $p.manifest_path
    $files = Get-ChildItem $dir -File | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)' } | Sort-Object Name
    $label = "$($p.name) $($p.version) ($($p.license))"
    if (-not $files) {
        $who = if ($p.authors) { $p.authors -join ', ' } else { 'the project contributors (see source)' }
        $missing += "$label`r`n  Authors: $who`r`n  Source:  $($p.repository)"
        continue
    }
    $text = ($files | ForEach-Object { "--- $($_.Name) ---`r`n" + ((Get-Content $_.FullName -Raw) -replace "`r?`n", "`r`n").Trim() }) -join "`r`n`r`n"
    if (-not $groups.Contains($text)) { $groups[$text] = New-Object System.Collections.ArrayList }
    [void]$groups[$text].Add($label)
}

$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine("SkyQuell includes the open-source libraries listed below.")
[void]$sb.AppendLine("Each is used under its own license, reproduced here. Thank you to their authors.")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("Libraries: $($pkgs.Count)")
[void]$sb.AppendLine("")
foreach ($k in $groups.Keys) {
    [void]$sb.AppendLine("=" * 78)
    foreach ($c in $groups[$k]) { [void]$sb.AppendLine($c) }
    [void]$sb.AppendLine("-" * 78)
    [void]$sb.AppendLine($k)
    [void]$sb.AppendLine("")
}
if ($missing) {
    [void]$sb.AppendLine("=" * 78)
    [void]$sb.AppendLine("These libraries ship no license file. Copyright belongs to the authors named;")
    [void]$sb.AppendLine("each is used under the license shown, whose standard text follows.")
    [void]$sb.AppendLine("-" * 78)
    foreach ($c in $missing) { [void]$sb.AppendLine($c); [void]$sb.AppendLine("") }
    [void]$sb.AppendLine(@'
--- MIT License ---
Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

--- BSD 3-Clause License ---
Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

--- Mozilla Public License 2.0 ---
Used unmodified. Its source code is available at the address listed above.
Full license text: https://mozilla.org/MPL/2.0/
'@)
}
[IO.File]::WriteAllText($Out, $sb.ToString(), (New-Object Text.UTF8Encoding($false)))
"crates: $($pkgs.Count)  groups: $($groups.Count)  missing: $($missing.Count)"
$missing
