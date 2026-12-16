# Push to talk for Freefall on Windows. Run with Windows PowerShell 5.1:
#   powershell -ExecutionPolicy Bypass -File clients\windows\voice\freefall-voice.ps1
#
# Hold Right Ctrl, speak, let go. Speech-to-text and the spoken reply are
# Windows' own (System.Speech, on this PC, no API key). The words go to
# Freefall as a task:
#   "show me ...", "where ...", "what ...", "how ..."  -> Guide (draws, never clicks)
#   "draw ..."                                        -> Drive on the app in front (real mouse)
#   anything else                                     -> Background on the app in front (your mouse stays yours)
# Esc twice stops a running task. Ctrl+C in this window quits.
param(
    [string]$Client = "C:\ft\release\freefall-windows.exe",
    [string]$Provider = "claude-code:claude-haiku-5-5",
    [int]$Port = 8765,
    [string]$TestWav = ""   # recognise this file instead of the microphone, run once
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Speech
Add-Type @"
using System; using System.Runtime.InteropServices;
public class FFVoice {
  [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int k);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
}
"@
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
$voice = New-Object System.Speech.Synthesis.SpeechSynthesizer
$voice.Rate = 1

function Test-Brain {
    $c = New-Object System.Net.Sockets.TcpClient
    try { $c.Connect("127.0.0.1", $Port); $true } catch { $false } finally { $c.Close() }
}
if (-not (Test-Brain)) {
    Write-Host "Starting the Freefall brain..."
    Start-Process (Join-Path $repo ".venv\Scripts\freefall.exe") -WindowStyle Hidden -WorkingDirectory $repo `
        -ArgumentList "serve", "--provider", $Provider, "--decider", "local", "--port", $Port
    for ($i = 0; $i -lt 30 -and -not (Test-Brain); $i++) { Start-Sleep 1 }
    if (-not (Test-Brain)) { throw "The Freefall brain did not start on port $Port." }
}

function Get-FrontApp {
    $procId = [uint32]0
    [FFVoice]::GetWindowThreadProcessId([FFVoice]::GetForegroundWindow(), [ref]$procId) | Out-Null
    (Get-Process -Id $procId -ErrorAction SilentlyContinue).ProcessName
}

function Invoke-Task([string]$text, [string]$app) {
    $text = ($text -replace '["\\]', ' ').Trim()
    if (-not $text) { $voice.Speak("I didn't catch that."); return }
    Write-Host "You: $text" -ForegroundColor Cyan
    $clientArgs = @("--brain", "ws://127.0.0.1:$Port/v1/session", "--seconds", "90", "--text", $text)
    if ($text -match '^(show|where|what|how|which|can you show|tell)\b' -or -not $app) {
        $clientArgs += "--mode", "guide"
    } elseif ($text -match '\bdraw\b') {
        $clientArgs += "--mode", "drive", "--drive-consent", "--private", $app
    } else {
        $clientArgs += "--mode", "background", "--private", $app
    }
    $said = @(); $failed = $false
    $ErrorActionPreference = "Continue"
    & $Client @clientArgs 2>&1 | ForEach-Object {
        $line = "$_"
        if ($line -match '^say:\s*(.+)$') {
            $said += $Matches[1]
            Write-Host "Freefall: $($Matches[1])" -ForegroundColor Green
            $voice.SpeakAsync($Matches[1]) | Out-Null
        } elseif ($line -match '^error:|ok=false') {
            $failed = $true
            Write-Host $line -ForegroundColor Yellow
        }
    }
    if (-not $said) {
        if ($failed) { $voice.Speak("Sorry, I couldn't finish that.") } else { $voice.Speak("Done.") }
    } else {
        while ($voice.State -eq "Speaking") { Start-Sleep -Milliseconds 100 }
    }
}

$rec = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$rec.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
if ($TestWav) {
    $rec.SetInputToWaveFile($TestWav)
    Invoke-Task "$($rec.Recognize().Text)" ""
    return
}
$rec.SetInputToDefaultAudioDevice()
$heard = [System.Collections.ArrayList]::Synchronized((New-Object System.Collections.ArrayList))
Register-ObjectEvent $rec SpeechRecognized -MessageData $heard -Action {
    [void]$Event.MessageData.Add($EventArgs.Result.Text)
} | Out-Null

$KEY = 0xA3  # Right Ctrl
Write-Host "Freefall is listening for you. Hold RIGHT CTRL, speak, let go. (Ctrl+C to quit)"
while ($true) {
    if ([FFVoice]::GetAsyncKeyState($KEY) -band 0x8000) {
        $voice.SpeakAsyncCancelAll()
        $app = Get-FrontApp
        $heard.Clear()
        [console]::Beep(880, 90)
        Write-Host "Listening..."
        $rec.RecognizeAsync([System.Speech.Recognition.RecognizeMode]::Multiple)
        while ([FFVoice]::GetAsyncKeyState($KEY) -band 0x8000) { Start-Sleep -Milliseconds 40 }
        $rec.RecognizeAsyncStop()
        Start-Sleep -Milliseconds 900   # let the last phrase arrive
        [console]::Beep(587, 90)
        Invoke-Task (($heard -join " ")) $app
        Write-Host "Hold RIGHT CTRL to talk again."
    }
    Start-Sleep -Milliseconds 40
}
