# Records docs/demo.avif, and docs/demo.gif for a browser without AVIF: the menu on the made-up
# list in providers.toml, browsing, then a run of every update, and sets its width in README.md.
# Needs ffmpeg, ffprobe and Windows Terminal.
# It opens a window of its own and sends keys to it only while that window is in front, so don't
# type until it closes (about 30 s).
$ErrorActionPreference = 'Stop'
$repo = Split-Path (Split-Path $PSScriptRoot)
# The fake kind, which the demo list uses, exists only in debug builds.
cargo build --manifest-path "$repo\Cargo.toml" -q
if ($LASTEXITCODE) { throw 'cargo build failed' }

# A home folder of its own keeps the demo out of the real list, cache and logs, and shows the
# list as ~\AppData\Roaming\update\providers.toml.
$work = Join-Path ([IO.Path]::GetTempPath()) 'update-demo'
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
$cfg = "$work\home\AppData\Roaming\update"
New-Item -ItemType Directory $cfg, "$work\home\AppData\Local" | Out-Null
Copy-Item "$repo\target\debug\update.exe" $work
$marks = "$work\home\marks.txt" -replace '\\', '/'
(Get-Content "$PSScriptRoot\providers.toml" -Raw).Replace('MARKS', $marks) | Set-Content "$cfg\providers.toml" -NoNewline

$title = 'update-demo'
$h = "$work\home"
# cmd /c: the window closes when update quits.
$cmd = "cd /d $h && set USERPROFILE=$h&& set LOCALAPPDATA=$h\AppData\Local&& set APPDATA=$h\AppData\Roaming&& $work\update.exe"

Add-Type -Namespace Demo -Name U -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int s);
public struct RECT { public int L, T, R, B; }
'@
$null = [Demo.U]::SetProcessDPIAware()
function Get-FrontTitle { $b = New-Object System.Text.StringBuilder 256; $null = [Demo.U]::GetWindowText([Demo.U]::GetForegroundWindow(), $b, 256); $b.ToString() }

Start-Process wt.exe -ArgumentList @('-w', 'new', '--size', '104,30', '--title', $title, '--suppressApplicationTitle', 'cmd', '/c', $cmd)
$sh = New-Object -ComObject WScript.Shell
$deadline = (Get-Date).AddSeconds(10)
while ((Get-FrontTitle) -ne $title) {
    if ((Get-Date) -gt $deadline) { throw 'the demo window did not come to the front' }
    $null = $sh.AppActivate($title)
    Start-Sleep -Milliseconds 200
}
$hwnd = [Demo.U]::GetForegroundWindow()
function Send-Key($k, $wait) {
    if ([Demo.U]::GetForegroundWindow() -ne $hwnd) { throw "another window is in front; stopped before sending $k" }
    $sh.SendKeys($k)
    Start-Sleep -Milliseconds $wait
}
Start-Sleep -Milliseconds 500

# Windows Terminal draws on the GPU, so the window's own picture is black: record its area of the
# screen instead. 9 is the window's bounds without its invisible resize border.
$r = New-Object Demo.U+RECT
$null = [Demo.U]::DwmGetWindowAttribute($hwnd, 9, [ref]$r, 16)
$w = ($r.R - $r.L) - (($r.R - $r.L) % 2)
$ht = ($r.B - $r.T) - (($r.B - $r.T) % 2)
# Lossless RGB, so no colour is smeared before the final encodes.
$raw = "$work\raw.mkv"
$ffArgs = @('-loglevel', 'error', '-y', '-t', '26', '-f', 'gdigrab', '-framerate', '15', '-offset_x', "$($r.L)", '-offset_y', "$($r.T)", '-video_size', "${w}x$ht", '-i', 'desktop', '-c:v', 'libx264rgb', '-crf', '0', '-preset', 'ultrafast', $raw)
$rec = Start-Process ffmpeg -PassThru -NoNewWindow -ArgumentList $ffArgs
Start-Sleep -Milliseconds 2500
Send-Key '{DOWN}' 600; Send-Key '{DOWN}' 600; Send-Key '{DOWN}' 600; Send-Key '{DOWN}' 900
Send-Key '{UP}' 500; Send-Key '{UP}' 500; Send-Key '{UP}' 700; Send-Key '{UP}' 900
Send-Key 'a' 1500
Send-Key '{ENTER}' 11000
$rec.WaitForExit()
Send-Key 'q' 300

# The title bar goes, and 2 px each side where the desktop shows through. No scaling: any ratio
# but 1:1 blurs the text, so the README shows the picture at half its width instead, pixel for
# pixel on a 2x screen and an even 2:1 on a 1x one.
$f = 'crop=iw-4:ih-64:2:62,fps=10'
ffmpeg -loglevel error -y -i $raw -vf "$f,palettegen=max_colors=64:stats_mode=diff" "$work\pal.png"
ffmpeg -loglevel error -y -i $raw -i "$work\pal.png" -lavfi "$f [x]; [x][1:v] paletteuse=dither=none:diff_mode=rectangle" "$repo\docs\demo.gif"
# AVIF is about a quarter of the GIF. 4:4:4 keeps coloured text sharp; 4:2:0 smears it.
ffmpeg -loglevel error -y -i $raw -vf "$f,format=yuv444p" -c:v libaom-av1 -crf 30 -cpu-used 6 -row-mt 1 "$repo\docs\demo.avif"
$half = [int](ffprobe -v error -select_streams v:0 -show_entries stream=width -of csv=p=0 "$repo\docs\demo.gif") / 2
$readme = "$repo\README.md"
$text = [IO.File]::ReadAllText($readme)
$pattern = '<img (width="\d+" )?src="docs/demo.gif"'
if ($text -notmatch $pattern) { throw 'README.md has no <img src="docs/demo.gif"> to size' }
[IO.File]::WriteAllText($readme, ($text -replace $pattern, "<img width=`"$half`" src=`"docs/demo.gif`""))
"wrote docs\demo.avif and docs\demo.gif, shown $half px wide in README.md"
