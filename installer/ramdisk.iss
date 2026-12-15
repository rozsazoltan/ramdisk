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
DefaultDirName={autopf}\RAMDisk
DefaultGroupName=RAMDisk
UninstallDisplayName={#MyAppName}
OutputBaseFilename=ramdisk-windows-x64-setup
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
PrivilegesRequired=admin
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
OutputDir={#OutputDirectory}
WizardStyle=modern

[Dirs]
Name: "{app}"; Permissions: admins-full system-full users-readexec

[Files]
Source: "{#ExecutablePath}"; DestDir: "{app}"; DestName: "{#MyAppExeName}"; Permissions: admins-full system-full users-readexec; Flags: ignoreversion

[Icons]
Name: "{group}\RAMDisk"; Filename: "{app}\{#MyAppExeName}"
