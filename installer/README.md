# Windows preview installer

The setup installs the CLI for the current user, with a selectable directory,
Start menu entry, and uninstaller. It does not install WinFsp, MemFs Extended,
or scheduled tasks, and it does not change `TEMP` or `TMP`. It does not require
administrator access. Use a disposable VM to test setup and removal.

## Release from GitHub Actions

Both workflows use the GitHub-hosted `windows-2022` runner. The image includes
PowerShell 7, Git, GitHub CLI, MSVC x64 Build Tools, a Windows SDK, and Inno
Setup 6 (`ISCC.exe`). Rust comes from `mise.toml` via jdx/mise. The jobs are
free for public repositories, so no self-hosted runner setup is needed.

After merging the stack, open **Actions → Release Windows installer → Run
workflow** on the default branch. The workflow selects the next UTC CalVer,
tests the CLI, and builds the setup before it writes a release commit and tag.
It publishes the installer and its SHA-256 file as a GitHub prerelease.

If GitHub rejects the version commit, check default-branch protection and
workflow token permissions. If a tag was created but the prerelease upload
failed, rerun with the existing tag in the `retry_tag` field. The retry checks
that the tag is on the default branch and matches both Cargo files.

The installer is not signed for unattended upgrades. The checksum is a file
integrity check, not a publisher signature.
