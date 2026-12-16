#ifndef MyAppVersion
  #error MyAppVersion must be supplied by build-installer.ps1
#endif
#ifndef MyFileVersion
  #error MyFileVersion must be supplied by build-installer.ps1
#endif
#ifndef MyIconPath
  #error MyIconPath must be supplied by build-installer.ps1
#endif

#define MyAppName "RAMDisk"
#define MyAppExeName "ramdisk.exe"

[Setup]
AppId={{E68CC62B-8044-4B5F-99BE-B915A0B4B489}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyFileVersion}
DefaultDirName={autopf}\RAMDisk
DefaultGroupName=RAMDisk
UninstallDisplayName={#MyAppName}
UninstallDisplayIcon={app}\ramdisk.ico
SetupIconFile={#MyIconPath}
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
Source: "{#MyIconPath}"; DestDir: "{app}"; DestName: "ramdisk.ico"; Permissions: admins-full system-full users-readexec

[Icons]
Name: "{group}\RAMDisk"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\ramdisk.ico"
