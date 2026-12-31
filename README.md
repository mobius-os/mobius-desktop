# Möbius desktop

The pictures show the app's own screens with example data.

**The start screen.** What you see before signing in, with the button that signs you in with your mobius.you account.

![The Möbius desktop start screen, with the Sign in with Möbius button](assets/screenshot-start.png)

**Your workspaces.** After signing in you pick a workspace, and it opens in the app window. Below them are the workspaces this computer hosts itself.

![The workspace list: two workspaces of the account, and two hosted on this computer, one running and one stopped](assets/screenshot-workspaces.png)

**A new workspace on this computer.** On a Mac or Linux you choose its processors, memory and disk.

![The New workspace form, with a name and sliders for processors, memory and disk](assets/screenshot-new-workspace.png)

Möbius for Mac, Windows and Linux, built with [Tauri](https://tauri.app). Like the
phone app: sign in once with mobius.you (on a Mac in the system sign-in sheet; on
Windows and Linux in a small sign-in window, where Google's sign-in continues in
your browser because Google doesn't allow signing in inside apps), see every
workspace of your account, and open any of them in the app. The Workspace menu
switches between them (Cmd/Ctrl+1–9), File → All workspaces (Cmd/Ctrl+Shift+O)
goes back to the list.

It uses each computer's own web engine (WebKit on Mac and Linux, WebView2 on
Windows) instead of shipping Chromium.

## How it's put together

- `ui/`: the start screen and workspace list (plain HTML, CSS and JS).
- `src-tauri/src/app.rs`: the app: one window with the list, and the open workspace over it.
- `account.rs`, `links.rs`, `store.rs`: mobius.you sign-in, where links may go, and what's
  kept between launches (the token lives in the computer's keychain).
- `platform.rs`: two things Tauri can't do, asked of each web engine directly: the
  workspace's first page carries mobius.you's one-time sign-in code in a request header,
  and on Mac and Linux the "stay on the workspace" rule is applied to the page itself, not
  to the sites it embeds in frames.
- A workspace's pop-ups open in a small window of the app, except Claude's and Google's
  sign-ins, which continue in the computer's browser (`links.rs` `browser_sign_in`,
  `popup-in-browser.js`).
- `workspace-bridge.js`: `window.MobiusNative` for the Möbius shell (sign out, Mac dictation),
  only in the workspace's own top-level page; only that workspace's address may call it.
- `src/mac/*.m`: the Mac's sign-in sheet (ASWebAuthenticationSession), dictation
  (SFSpeechRecognizer) and the guards on page navigation, permissions and closing, small
  Objective-C files with a plain C interface, compiled by `build.rs` on a Mac.

## Workspaces on this computer (Apple silicon Macs on macOS 13 or later, Windows with WSL, and Intel or AMD Linux PCs)

Besides the workspaces of the account, the list has an **On this computer** section: New
workspace runs Möbius on this Mac, in its own private Linux machine. It is the same Möbius
container a server runs, inside a Debian machine that [Lima](https://lima-vm.io) runs with
the Mac's own virtualization. Nothing has to be installed: the app ships Lima
(`scripts/fetch-lima.sh`, run before every Mac and Linux build).

- `src-tauri/src/local/`: `mobius-host.yaml` is the machine (Docker Engine, Möbius as a
  systemd service, Rosetta for the amd64 image), `machine.rs` sizes and fills it in,
  `lima.rs` runs `limactl`, `mod.rs` is create, start, stop and delete for the start screen.
- The machine shares no folders with the Mac and only the workspace's port is reachable, on
  the Mac's loopback (`http://127.0.0.1:<port>`). Its secret key is made inside it.
- Machines live in `~/.mobius-desktop/lima` (a short path: macOS limits socket paths) and keep
  running when the app quits. Delete removes the machine and everything in the workspace.
- For now the workspace is reachable from this Mac only and signs people in itself; a
  mobius.you address (phone, webhooks) is next.
- It needs macOS 13 or later (Lima's Apple virtualization and Rosetta for Linux). On older
  macOS, and on Intel Macs, the section isn't shown; the account's workspaces work as before.

### On Linux

The same machine, made by the same Lima, which here runs it with the system's own QEMU and
the kernel's KVM (`vm-linux.yaml`; the Mac's part is `vm-mac.yaml`). Create, start, stop,
resize, delete and Möbius's own updates are the Mac's code.

- It needs an Intel or AMD processor with virtualization turned on. On ARM Linux the section
  isn't shown, since the Möbius image is amd64 only; the account's workspaces work as before.
- QEMU 6.2 or later, its UEFI firmware (OVMF) and ssh come from the system, not the app. Until
  they're there and the account may use `/dev/kvm`, the section is a setup card (`linux.rs`):
  a checklist of what the computer has, and **Set up this computer**, which asks for the
  password in the system's own prompt (pkexec), installs what's missing with apt, dnf, pacman
  or zypper, and adds the account to the `kvm` group. That counts from the next login; where
  `setfacl` is installed the access is there at once. The card looks again every few seconds.
- A machine is never started without KVM: Lima would run it in software, far too slowly for
  Möbius. A development build can allow that with `MOBIUS_ALLOW_EMULATION=1`.
- Lima can't keep a QEMU machine from the computer's loopback, as it does on a Mac, so the
  machine's own firewall refuses it (`computer-guard.sh`), for Möbius's container too. Root of
  the machine itself could turn that off; Möbius runs in a container without that right. New
  workspace says so.
- Machines keep running when the app quits, but an AppImage's files are only there while it's
  open: from one, Lima is copied to `~/.mobius-desktop/lima-program/<version>` first.

### On Windows

The same Möbius and setup script (`provision.sh`), in a WSL 2 distribution of its own per
workspace (`wsl.rs`), imported from Debian 13's root filesystem (the official Docker image's
layer, downloaded from Docker Hub on the first New workspace and checked against its digest).
`engine.rs` picks Lima or WSL; the rest of `local/` is the same on both.

- Needs WSL from the Microsoft Store. Until it works, the section is a setup wizard
  (`setup.rs`) in four steps: **Check this PC**, **Choose a drive**, **Install**, **Restart**.
  - The check asks Windows, without administrator rights (PowerShell, no window): its build
    (19041 or later), virtualization (a running hypervisor, or the firmware setting), Virtual
    Machine Platform, a pending restart, Windows' own drive's free space, and whether the WSL
    program answers. It shows them as a checklist with a plain diagnosis: not installed, partly
    installed (and which part is missing), a restart pending, ready, or something only the
    person can fix (an old Windows, virtualization off in the firmware) with what to do.
  - **Install WSL** (or **Finish installing WSL** for a partial install) needs about 3 GB free
    on Windows' own drive, where WSL always goes (about 1.2 GB installed, plus its 0.4 GB
    download and Windows Installer's working room), measured again as it's pressed (while it
    can't be measured, Install waits and the card says how to add WSL by hand), and a
    drive with 16 GB free for workspaces, picked from the computer's drives. Windows asks for
    permission, then the app runs
    `wsl --install --no-distribution` as administrator with no window (`wsl.rs` `install`).
    Workspaces and the Linux download go on the chosen drive, and so does WSL's swap file
    (`swapfile=` in `%USERPROFILE%\.wslconfig`, unless it's already set there).
  - **Remove WSL and start over**, offered while something of WSL is there but not working,
    asks first, then (as administrator) shuts WSL down, runs `wsl --uninstall` and turns off
    Virtual Machine Platform and the Windows Subsystem for Linux feature; Windows then needs a
    restart. Distributions' files stay on disk.
  - **Restart now** follows an install or a removal. WSL ready without a restart offers
    **Reopen Möbius**. A No in Windows' prompt changes nothing; a failure says why in WSL's
    words, with the manual routes (Windows features and the Store, or the same command in
    PowerShell). **Check again** asks Windows once more.
- New workspace lists the computer's own drives with their free space, starting on the one
  chosen in the setup; a drive with less than 16 GB free can't be chosen, and the app checks
  again as it creates. On the drive holding the app's data the machine goes there, on any other
  in `<drive>:\Mobius workspaces\m-<id>`, with the Linux download beside it. The start screen
  asks for the space again every few seconds while it matters, and when its window comes back.
- Processors and memory are WSL's own, shared by all its distributions (`.wslconfig`), so
  the form doesn't ask for them and there's no Resize; the disk grows as it fills.
- All WSL distributions share one Linux VM and its network, where two Dockers would undo
  each other's rules: one workspace on this computer runs at a time. A start or a new
  workspace is refused while another one runs or is still starting.
- Stop ends the distribution without running anything in it, since any command in a stopped
  one starts it again. WSL 2.6.2 and later shut it down cleanly, Möbius included; an older
  WSL ends it at once.
- A new workspace whose first boot was interrupted (no connection, say) is finished by its
  next Start.
- A workspace isn't as separate from the computer as on a Mac, where each has a virtual
  machine of its own. Windows' drives aren't mounted and Windows programs can't be run from
  inside (`/etc/wsl.conf`), but those are settings, not a boundary: all distributions share
  WSL's virtual machine, and root in one can still
  [mount a drive by hand](https://learn.microsoft.com/en-us/windows/wsl/wsl-config#automount-settings)
  or change the settings, reaching the files the person can. New workspace says so.
- The port reaches Windows through WSL's localhost forwarding.
- Machines live in the app's local data folder (`%LOCALAPPDATA%\you.mobius.desktop\machines`)
  as `Mobius-m-<id>` in `wsl --list`. A process of the app's keeps a started one running,
  also after the app quits.

## Limits (1.0.0)

- Signs in as the `mobius-desktop` client with its own return link
  (`you.mobius.desktop://auth/callback`) and reports itself as a `macos`, `windows` or
  `linux` device (mobius-os/mobius.you#257).
- The Mac app is signed and notarized from 1.0.0 on (see Sign the Mac app). The Windows
  installer is signed from 1.0.0 on too, with BaseLoop LTD as its publisher (see Sign the
  Windows installer). Windows installers up to 0.2.4 are unsigned.
- No desktop notifications yet: the shell's web push doesn't work in an embedded web engine.
- Dictation is Mac only. On Linux the keychain is the Secret Service (GNOME Keyring,
  KWallet); without one the app can't keep you signed in.

## Develop

Install [Tauri's prerequisites](https://tauri.app/start/prerequisites/) (Rust; on Linux
the WebKitGTK 4.1 development packages; on a Mac the Xcode command line tools), then:

    npm install
    npm start                 # run from source
    npm test                  # unit tests

`npm start` runs the app inside a development bundle without the Mac usage texts, so
dictation is off there; try it in a built app.

Built Mac apps are signed with the hardened runtime, which refuses the microphone and camera
unless the signature allows them; `src-tauri/Entitlements.plist` does.

End-to-end on Linux, against a stand-in mobius.you and a stand-in workspace on https
(see `e2e/linux.sh` for the setup it expects, and `.github/workflows/build.yml` for a
complete example): signs in with email, opens the workspace signed in, checks the bridge
and link rules, signs out from the workspace, signs in with Google through the "browser",
and relaunches; screenshots land in `OUT`.

    APP=src-tauri/target/debug/mobius-desktop CERT=… KEY=… OUT=dist/e2e sh e2e/linux.sh

## Build

    npx tauri build --target universal-apple-darwin   # Mac: .app and .dmg (on a Mac)
    npx tauri build --bundles nsis                    # Windows installer (on Windows)
    npx tauri build --bundles deb,appimage            # Linux

Pull requests and Actions → Build → Run workflow build all three in GitHub Actions, unsigned.

## Release

Actions → Release → Run workflow builds `main` for Mac and Linux, waits for an approval, signs
the files and puts them on a draft release. Windows joins them once it's switched on (below).

It asks what to release:

| Choice | Draft releases |
|---|---|
| all together | `v<version>`, with the files of every system |
| all separately | `v<version>-mac`, `v<version>-linux` and, once it's on, `v<version>-windows` |
| only Mac, only Linux, only Windows | that system's own, such as `v<version>-mac` |

A version is released once for each system: after `v1.1.0-mac`, 1.1.0 can still follow for Linux,
also from a later commit, but not for Mac again. GitHub calls only one release the latest, so
once systems are released separately, link to a release itself, not to `/releases/latest`.

1. Raise the version (`package.json`, `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and
   its lock file) and merge that.
2. Run the workflow. When it asks, look at what changed since the last release, above all in
   `scripts/` and `.github/`, then approve: **the approval lets that code use the keys.**
3. While Windows is off, build its installer from the same commit (`git checkout` the one in
   the run's summary, then `sh scripts/build-windows-signed.sh`, see Sign the Windows
   installer) and add it to the draft as `Mobius_<version>_x64-setup.exe`. For a release of its
   own, make that draft with it:

       gh release create v<version>-windows Mobius_<version>_x64-setup.exe --draft \
         --target <commit> --title "Möbius <version> for Windows" --notes ""

4. Test the files of the draft release, add its notes, and publish it. If you made the draft
   first, your notes stay.

To replace a draft after a fix, run the workflow again. It stops if the draft has files from
the old commit that it didn't build itself, such as that installer: delete them from the draft,
**Re-run failed jobs**, and add them again once they're built from the new one.

Before switching between together and separately, delete the old draft, or that system's files
from it (for Linux, `SHA256SUMS` and `SHA256SUMS.asc` too). The run can't see drafts until its
last job, so it would only stop there, after signing; **Re-run failed jobs** then finishes it.

With the draft option off, the files only stay with the run (Summary → Artifacts), so any
version can be tried. If a signing job fails, such as when Apple is slow, **Re-run failed
jobs** signs again without building again, after another approval.

### Keys

The jobs that compile the app, with the hundreds of packages it's built from, get no keys.
The jobs that sign get them from two
[environments](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments),
`release-signing` (Mac and Linux) and `release-signing-windows`. Each needs, under Settings →
Environments: required reviewers, no bypass for administrators, and `main` as its only
deployment branch. Never save a key as a repository secret: anyone who can push a branch could
read it.

On the Mac that has the keys, once and whenever one is renewed:

    bash scripts/release/set-up-keys.sh <certificate.p12> <.env with the Apple values>

It checks the environment and every key before it saves any. For Linux it saves a subkey of
the release key that can only sign, and names it at the end; the release key itself stays on
that Mac. If the subkey leaks, revoke it there and publish the public key again:
`gpg --edit-key <fingerprint of the release key>`, then `key <ID of the subkey>`, `revkey` and
`save`. Select it by its ID: its number depends on the key's other subkeys, revoked ones too.

### Windows

Windows is off until Certum agrees to signing on GitHub. Then, on a Mac that is set up to sign
the Windows installer (below), by someone BaseLoop LTD authorizes:

    bash scripts/release/check-environment.sh release-signing-windows &&
      security find-generic-password -s mobius-windows-signing -w |
      gh secret set CERTUM_LOGIN --env release-signing-windows &&
      gh variable set WINDOWS_SIGNING --body on

## Sign the Mac app

A Mac app downloaded from the web opens without a warning only when it's signed with a
**Developer ID Application** certificate and notarized by Apple. Only the Account Holder of
the Apple Developer team can create that certificate, once, from a signing request
(Keychain Access → Certificate Assistant) made on the Mac that will sign.

On that Mac, with a Team key from App Store Connect → Users and Access → Integrations:

    export APPLE_SIGNING_IDENTITY="Developer ID Application: <name> (<team ID>)"
    export APPLE_API_ISSUER=<issuer ID> APPLE_API_KEY=<key ID>
    export APPLE_API_KEY_PATH=<path to AuthKey_<key ID>.p8>
    npx tauri build --target universal-apple-darwin --bundles app,dmg
    sh scripts/notarize-mac-dmg.sh
    sh scripts/check-mac-signing.sh

Tauri signs, notarizes and staples the app, but only signs the .dmg, so
`scripts/notarize-mac-dmg.sh` notarizes and staples that. `scripts/fetch-lima.sh` signs the
`limactl` inside the app. The identity in the environment replaces the ad-hoc one in
`tauri.macos.conf.json`.

The Release workflow (see Release) does the same in GitHub.

## Sign the Linux checksums

From the first signed release on, each release's Linux installers come with `SHA256SUMS`,
their checksums, and `SHA256SUMS.asc`, its GPG signature. Once, make the release key
(`gpg --full-generate-key`), back it up, and publish its public half
(`gpg --armor --export <fingerprint>`) and fingerprint on mobius.you. Use the same key for
every release.

The Release workflow (see Release) signs them. To do it by hand, put the .deb and .AppImage
in one folder, with the names they're published under, then:

    GPG_KEY=<fingerprint> sh scripts/sign-checksums.sh <folder>
    gh release upload <v<version> or v<version>-linux> <folder>/SHA256SUMS <folder>/SHA256SUMS.asc

To check a download, with the public key imported (`gpg --import`) and its fingerprint
compared with the published one:

    gpg --verify SHA256SUMS.asc SHA256SUMS
    sha256sum --ignore-missing -c SHA256SUMS

## Sign the Windows installer

Windows shows who published a program only when it's signed. SmartScreen can still warn
until enough people have installed the app. The installer is signed with a **Certum Standard
Code Signing in the Cloud** certificate issued to BaseLoop LTD, the publisher Windows shows.
Certum lets only people the company authorizes use it, so for now it's signed on the Mac of
one of them (see Release, Windows).

Once, on that Mac, with read access to this repository and a screenshot of the QR code that
sets up the SimplySign app:

    sh setup-windows-signing.sh <screenshot of the QR code>

Send whoever signs `scripts/setup-windows-signing.sh` on its own; it needs nothing else from
here. It installs the tools, clones this repository to `~/mobius-desktop-app`, and saves the Certum
login in the keychain, as `<email>|<secret from the QR code>` under
`mobius-windows-signing`. Then it builds the signed installer of the latest release that covers
Windows (`v<version>` or `v<version>-windows`) and leaves it on the desktop. Running it again
does the same for whatever release that is by then.

To build another version on that Mac, such as one released for Mac and Linux separately and
not yet for Windows, with its commit checked out:

    sh scripts/build-windows-signed.sh

It tries the login, builds, signs the app, the uninstaller and the installer, stops if any
of that fails, and says where the installer is. Before publishing any signed installer, look
at its Properties → Digital Signatures on Windows, install it, upgrade from the previous
version, and uninstall.

## License

[MIT](LICENSE)
