; The Windows installer, built by the release workflow with Inno Setup:
;   ISCC /DVersion=X.Y.Z /DSource=<folder with hidegit.exe and LICENSES.txt> /O<output> hidegit.iss
;
; It installs for the current user, in %LOCALAPPDATA%\Programs\hideGit, and asks
; for no administrator rights. A newer installer upgrades an installed copy.

#ifndef Version
  #error Pass the version: /DVersion=X.Y.Z
#endif
#ifndef Source
  #define Source "..\..\target\release"
#endif

[Setup]
; Never change the AppId: it is how a new version finds the installed one.
AppId={{61B6F873-65B1-4804-90C2-707E812FC568}
AppName=hideGit
AppVersion={#Version}
AppVerName=hideGit {#Version}
AppPublisher=hideGit contributors
AppPublisherURL=https://youhide.github.io/hideGit/
AppSupportURL=https://github.com/youhide/hideGit/issues
AppUpdatesURL=https://github.com/youhide/hideGit/releases
AppComments=A desktop Git client with pull request alerts built in
VersionInfoVersion={#Version}
DefaultDirName={autopf}\hideGit
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
SetupIconFile=..\..\assets\generated\hidegit.ico
UninstallDisplayIcon={app}\hidegit.exe
UninstallDisplayName=hideGit
WizardStyle=modern
ShowLanguageDialog=auto
CloseApplications=yes
RestartApplications=no
Compression=lzma2/ultra64
SolidCompression=yes
OutputBaseFilename=hideGit-{#Version}-windows-x86_64-setup

; The languages hideGit itself is in.
[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Source}\hidegit.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\git\*"; DestDir: "{app}\git"; Flags: ignoreversion recursesubdirs createallsubdirs

; What an older version left there and this one does not have.
[InstallDelete]
Type: filesandordirs; Name: "{app}\git"
Type: files; Name: "{app}\LICENSE.txt"

[Registry]
; hideGit writes this itself, before its first notification. It only has to go again.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\com.youhide.hidegit"; Flags: uninsdeletekey dontcreatekey

[Icons]
Name: "{autoprograms}\hideGit"; Filename: "{app}\hidegit.exe"
Name: "{autodesktop}\hideGit"; Filename: "{app}\hidegit.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\hidegit.exe"; Description: "{cm:LaunchProgram,hideGit}"; Flags: nowait postinstall skipifsilent
; hideGit runs this to update itself, and says whether to open it again.
Filename: "{app}\hidegit.exe"; Flags: nowait; Check: Reopens

[Code]
function Reopens: Boolean;
begin
  Result := ExpandConstant('{param:reopen|no}') = 'yes';
end;
