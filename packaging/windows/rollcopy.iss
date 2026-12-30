; Rollcopy installer for Windows (Inno Setup 7; release.yml pins the version).
;
;   iscc /DAppVersion=0.12.0 packaging\windows\rollcopy.iss
;
; Needs target\release\rollcopy.exe (cargo build --release -p rollcopy-app).
; Writes dist\rollcopy-<version>-windows-x86_64-setup.exe.
;
; Installs for the current user only (no admin prompt) into
; %LOCALAPPDATA%\Programs\Rollcopy, with a Start Menu entry. It also registers
; the app id Rollcopy's notifications use (AppId below must match notify.rs),
; so they show "Rollcopy" instead of "Windows PowerShell".
; Uninstalling keeps settings and copied files; it deletes the thumbnail cache.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#define NotifyAppId "ankurk91.Rollcopy"
#define Repo "https://github.com/ankurk91/rollcopy-desktop-app"

[Setup]
; Never change: Windows uses it to find an existing install to upgrade.
AppId={{F1D9CFD4-F289-4024-82AF-79654117D751}
AppName=Rollcopy
AppVersion={#AppVersion}
AppVerName=Rollcopy {#AppVersion}
AppPublisher=ankurk91
AppPublisherURL={#Repo}
AppSupportURL={#Repo}/issues
AppUpdatesURL={#Repo}/releases
PrivilegesRequired=lowest
DefaultDirName={autopf}\Rollcopy
DisableProgramGroupPage=yes
DisableDirPage=yes
; A 64-bit installer (Inno Setup 7 builds 32-bit ones unless told), which
; also makes x64compatible the default for the two Architectures directives.
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
SetupIconFile=..\icons\rollcopy.ico
UninstallDisplayIcon={app}\rollcopy.exe
UninstallDisplayName=Rollcopy
; Rollcopy holds this mutex while it runs (instance.rs, APP_MUTEX): Setup and
; Uninstall ask the user to quit it first, since it may be in the tray and
; doesn't close during a copy. Same name in both places.
AppMutex=ankurk91.Rollcopy
CloseApplications=yes
RestartApplications=no
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\..\dist
OutputBaseFilename=rollcopy-{#AppVersion}-windows-x86_64-setup
VersionInfoVersion={#AppVersion}
VersionInfoProductName=Rollcopy
VersionInfoDescription=Rollcopy installer

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\target\release\rollcopy.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\icons\rollcopy.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
; Written by packaging/notices.sh in release.yml.
Source: "..\..\target\release\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Rollcopy"; Filename: "{app}\rollcopy.exe"
Name: "{autodesktop}\Rollcopy"; Filename: "{app}\rollcopy.exe"; Tasks: desktopicon

[Registry]
; Name and icon for notifications from this app id (read by Windows, not Rollcopy).
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#NotifyAppId}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#NotifyAppId}"; ValueType: string; ValueName: "DisplayName"; ValueData: "Rollcopy"
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#NotifyAppId}"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\rollcopy.ico"

[Run]
Filename: "{app}\rollcopy.exe"; Description: "{cm:LaunchProgram,Rollcopy}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Thumbnails only (safe to lose); settings and the log stay, like copied files.
Type: filesandordirs; Name: "{localappdata}\ankurk91\rollcopy\cache"
