# Security and privacy

## Mods have your access

A mod is trusted JavaScript running inside Hyper-0x ADE. It can run programs with your environment, fetch URLs and read files.
The built-in file API limits writes to the app home, but a mod can run a program to write elsewhere. That is not a security boundary.
Mods can also run programs on connected machines.

There is no permission prompt for each program or network request. Read a mod before installing it, and treat it like a shell script you would run yourself.
Layouts can load mods. Check those references too.

## What stays on disk

The default app home is `~/.config/h0x-ade`, including on macOS and Windows (under your user home).
`XDG_CONFIG_HOME` changes the config root. `H0X_ADE_HOME` selects an app home directly and takes precedence.

This folder holds your settings, keys, layouts, mods, generated agent guide and API types.
It also holds mod data, shared state, window positions, this screen's focus and zoom, update notes and cached media.
Mods may store sensitive data here. Hyper-0x does not encrypt this folder.
The [installed guide's file map](../defaults/AGENTS.md#the-files) explains the files.

Spaces, tabs and splits are stored in each machine's core document, not in the app home.
Terminals and their output belong to [h0x-core](https://github.com/vjk7989/h0x-ADE-core).
Removing the app home does not stop the core or erase its data.

The app exposes a local control socket in its home so agents can inspect and drive the window.
Treat access to that home as access to the window and its commands.
Remote connections use SSH through the core.

## Updates and signing

Installed releases check GitHub Releases, download an update, and check its SHA-256 checksum against the release manifest before unpacking it.
The app switches to the downloaded version on quit. Source builds do not update themselves.
Core updates are handled separately by the core's updater.

Every release file the app reads (the manifest, the update, its notes, the core installer) has a minisign signature beside it (`<file>.minisig`).
The app checks it against the release public key built into it (key id `29957E064EAB76C4`) and refuses a file whose signature is missing, unreadable or by another key.
The signature must also name the file it was made for (`file:<name>` in its trusted comment), so one signed file cannot be served in place of another.
Downloads go over HTTPS only, to GitHub's release hosts (`github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`); a redirect anywhere else is refused.
An older signed manifest can still be served in place of the newest one; the app then sees no newer version, it never installs an older one.

The release pipeline supports Apple Developer ID signing on macOS and Azure artifact signing on Windows when their credentials are configured.
Without them, packages can be unsigned or ad hoc signed.
On macOS the installer and updater verify certificate-signed bundles and preserve their signatures.
Apple notarization is tested separately; it is not required for publishing a release.
Do not assume every download is notarized or signed.

## What Hyper-0x sends

Release builds send two kinds of data to PostHog (EU): usage events and failure reports. The data is not anonymous: while you are signed in, it is linked to your Hyper-0x account ID.

- Usage events: on by default. Nothing is kept until you accept the Terms and Privacy Policy (version `beta-1`) with the required checkbox at sign-in. To turn them off, open Settings > Info and, under Privacy, switch off "Share usage analytics". To opt out by email, see the Privacy Policy at https://pavii.tech/hyperox/privacy. Turning the switch off sends what is already queued, then stops. Nothing from a time when it was off, or before you agreed to the terms, is sent later: a prompt or daily number from then stays on this computer. They carry app and device info, which features and agents you use, model names, tool, MCP server and skill names, tokens used, estimated cost, tokens saved by Token Saver, and **the text of your prompts to agents**. They appear as events such as `$ai_generation`, `$ai_trace`, `token_saver_daily` and `consent_set`.
- Prompt text: read today for Claude Code started by Hyper-0x on this computer. It includes what you paste into a prompt and what you dictate with voice typing. Before a prompt is queued, `h0x-core` replaces known secret formats (API keys, tokens, private keys, `password=` values) with `[redacted]`. This is a list of patterns, so it can miss a secret. The app then replaces absolute file paths with `[path]` (your home folder with `~`) and cuts the text to 2,000 characters. Relative paths and names stay. If the core cannot clean a prompt, its text is not sent. Agent replies, terminal output and file contents are not collected, unless you paste them into a prompt.
- Your own activity record (`usage/activity.json` in the app home: per day, how long agents worked, how many ran and how many tokens they used) stays on this computer and is never sent, whatever the analytics setting says. Delete the file to clear it.
- Failure reports (a crash, or a failed install or update): always sent, whatever that setting says and also before you accept the terms. They carry the error text, the crash location and function names, and device details (OS version, CPU, memory, language, time zone). Paths are removed as above, as are e-mail addresses, the private parts of links and your user name, and the text is cut short.
- Sign-in result: each sign-in attempt ends with a `signin_result` event that carries one word: `ok`, `cancelled`, `timeout`, `network`, `rejected`, `listener`, `storage` or `other`. No email, provider, link or error text. It is a usage event, so the same switch governs it.
- Update events: `update_checked`, `update_downloaded`, `update_applied`, `update_rolled_back` (each names the part, `app`, `core` or `runtime`, and the versions involved; no paths). They are usage events, so the same switch governs them.
- If a new app version does not start within 60 seconds (it crashes, hangs or exits), Hyper-0x goes back to the version that worked and sends a failure report, `app_update_failed` (step `rollback`), whatever the setting says. The old version is kept next to the new one until the new one has started fine 3 times. If one version fails twice in a row, Hyper-0x stays on the old one until a newer release is out.

Each event carries the Hyper-0x version, the operating system, the CPU architecture and an ID. Signed out, the ID is a random install ID made on this computer. Signed in, it is your Hyper-0x account ID (not your email); with the switch on, signing in also links the install ID to the account and records the sign-in provider. Events wait in `analytics/` and `reports/` in the app home and are sent about once a minute and when the app quits, over https only. Builds made without a PostHog key (your own builds) send nothing.

Hyper-0x also goes online for update checks (above), signing in and staying signed in, downloads you start (a voice model, OpenCode), your SSH machines, phone and Telegram pairing, network requests made by mods you install, and feedback you choose to send. The agents you run connect to their own providers.
A bug report (Report bug) is sent only when you press Send, also when usage sharing is off. It holds your text, your email if you typed one, app and core version, system details, layout name, your screenshots as JPEG, your account or install ID and, if ticked, the last 200 lines of the local core's log. Paths, your home folder's name, email addresses and secrets are removed from the text and the log first, and the window shows what is sent; what is on a screenshot is sent as it is, though the picture may be made smaller. Offline, it waits in the app home and goes out later. It goes to our PostHog project. A build without our PostHog key does this instead: feedback is drafted for you to review, and sending opens a prefilled new issue in your browser, on the public GitHub repository `hyper-0x/h0x-ADE-Releases`. The draft travels in that link: your message, your email if you typed one, app and core version, OS and CPU architecture, layout name and the number of screenshots. The issue is public once you submit it, email included. The app does not upload screenshots and does not post the issue itself.

When you sign in, the desktop app also sends the id token to Google Identity Toolkit (`accounts:lookup`) to read the account email.

[Back to Hyper-0x](../README.md)
