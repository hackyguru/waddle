' Hidden launcher for the Waddle (Dev) desktop shortcut.
' Resolves start-waddle.ps1 next to this file, so the repo can move.
Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")
dir = fso.GetParentFolderName(WScript.ScriptFullName)
sh.Run "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File """ & dir & "\start-waddle.ps1"" -Dev", 0, False
