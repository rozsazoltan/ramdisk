#ifndef MyAppVersion
  #error MyAppVersion must be supplied by build-installer.ps1
#endif

#define MyAppName "RAMDisk"
#define MyAppExeName "ramdisk.exe"

[Setup]
AppId={{E68CC62B-8044-4B5F-99BE-B915A0B4B489}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppVersion}
DefaultDirName={localappdata}\Programs\RAMDisk
DefaultGroupName=RAMDisk
UninstallDisplayName={#MyAppName}
OutputBaseFilename=ramdisk-windows-x64-setup
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
OutputDir={#OutputDirectory}
WizardStyle=modern

[Files]
Source: "{#ExecutablePath}"; DestDir: "{app}"; DestName: "{#MyAppExeName}"; Flags: ignoreversion

[Icons]
Name: "{group}\RAMDisk"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--help"
