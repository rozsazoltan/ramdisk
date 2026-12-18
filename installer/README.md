# Windows preview installer

The setup requires administrator access and installs the desktop app and CLI
for all users into the fixed, administrator-protected `%ProgramFiles%\RAMDisk`
folder. The installation folder cannot be changed because the protected runtime
requires an administrator-protected location. A Start
menu entry and uninstaller are included. The setup does not install WinFsp,
MemFs Extended, or scheduled tasks, and it does not change `TEMP` or `TMP`.
Use Setup inside the app to select the backend and install the protected
`runtime` folder and tasks. The uninstaller removes the installed controller
and uninstaller; remove RAMDisk tasks in Setup before uninstalling, and remove
the runtime folder manually if desired. Use a disposable VM to test setup and
removal.

## Release from GitHub Actions

Both workflows use the GitHub-hosted `windows-2022` runner. The image includes
PowerShell 7, Git, GitHub CLI, MSVC x64 Build Tools, a Windows SDK, and Inno
Setup 6 (`ISCC.exe`). Rust comes from `mise.toml` via jdx/mise. The jobs are
free for public repositories, so no self-hosted runner setup is needed.

After merging the stack, open **Actions → Release Windows installer → Run
workflow** on the default branch. The `channel` input selects the next UTC
CalVer. A `prerelease` run creates `YYYY.M.PATCH-rc.N`; consecutive prerelease
runs for the same unreleased patch increment `N` (`-rc.1`, `-rc.2`, ...).
A `stable` run advances to the next patch (`YYYY.M.PATCH`), after which a new
prerelease starts at `-rc.1`. The workflow tests
the CLI and builds the setup before it writes a release commit and tag. It
publishes the installer and its SHA-256 file, marking the GitHub release as a
prerelease only for `-rc.N` versions, along with `ramdisk-windows-x64.exe` and
its `.sha256` file for in-app self-update.

The tag, CLI output, Cargo package version, and Windows `ProductVersion` keep
the full version string, including `-rc.N`. Windows file metadata uses four
numeric fields: stable versions use `YYYY.M.PATCH.0`, and release candidates use
`YYYY.M.PATCH.N`. The setup's `VersionInfoVersion` receives this numeric form
while `AppVersion` receives the full canonical version.

RAMDisk self-update uses the portable executable assets: launch checks are
limited to one initial check plus two retries per app launch, and a daily
scheduled task stages updates for installation before the service mounts on its
next start. The app can also apply an update interactively after confirmation by
closing itself, stopping tasks safely, replacing the verified files, recreating
tasks, and reopening.

If GitHub rejects the version commit, check default-branch protection and
workflow token permissions. If a tag was created but the upload failed, rerun
with the existing stable or `-rc.N` tag in the `retry_tag` field. The retry
checks that the tag is on the default branch and matches both Cargo files.

The installer is not signed for unattended upgrades. The checksum is a file
integrity check, not a publisher signature.
