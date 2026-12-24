# Code signing

What the installers are signed with, and how to get and renew the certificates. How the workflow
is built, and which job may see which secret, is written in
[`release.yml`](../.github/workflows/release.yml) itself; that is the one place it is kept up to date.

| Installer | Signature today | What people see |
| --- | --- | --- |
| Windows (`.msi`, `.exe`) | for the updater only | "Windows protected your PC", then *More info* → *Run anyway* |
| macOS (`.dmg`) | for the updater only | "App is damaged"; the release notes say what to do |
| Linux | for the updater only | nothing |

The updater signature lets an installed app check that an update comes from us. It says nothing to
the operating system.

## macOS

Apple wants the app signed with a Developer ID and notarized, or Gatekeeper refuses to open it. That
takes an [Apple Developer account](https://developer.apple.com/) (99 USD a year) and a Mac with Xcode.

1. **Certificate.** Xcode → Settings → Accounts → *Manage Certificates* → **+** → *Developer ID
   Application*. In Keychain Access, export it as a `.p12` with a password.
2. **As text**, for GitHub: `base64 -i certificate.p12 -o certificate_base64.txt`
3. **Password for notarizing.** [account.apple.com](https://account.apple.com/) → *App-Specific
   Passwords* → a new one.
4. **Secrets.** In the repository `stashpad`: Settings → Environments → `release`. Not among the
   repository secrets, which any branch can read.

| Secret | Holds |
| --- | --- |
| `APPLE_CERTIFICATE` | the content of `certificate_base64.txt` |
| `APPLE_CERTIFICATE_PASSWORD` | the password of the `.p12` |
| `APPLE_SIGNING_IDENTITY` | the exact name, such as `Developer ID Application: Name (TEAMID)` |
| `APPLE_ID`, `APPLE_PASSWORD` | the Apple account and the password from step 3 |
| `APPLE_TEAM_ID` | the ten characters of the team |

Delete the `.p12` and the text file afterwards, or keep them in a password manager.

**Renewing.** A Developer ID certificate runs out after five years. Repeat steps 1, 2 and 4. What was
signed and notarized before keeps working. The membership has to be renewed every year.

The workflow does not sign for macOS yet. It takes a job of its own on `macos-latest` between
`build` and `sign`, with `environment: release`: not in `build`, which runs the code of every
dependency next to it, and not in `sign`, which gets the finished packages.

## Windows

The installers are **not** signed for Windows, on purpose for now: a certificate costs a few hundred
euros a year, and SmartScreen goes on warning until enough people have installed what it signed.

Since 2023 the key of such a certificate has to live in hardware, so there is no `.pfx` to put among
the secrets any more. It takes a service that signs remotely, called from a job of its own on
`windows-latest` between `build` and `sign`. It has to run before `sign`: the updater signature
covers the finished file, and signing changes it.
