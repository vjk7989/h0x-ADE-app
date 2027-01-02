# Changelog

## [Unreleased]

### Added

- Change your shortcuts in Settings > Keyboard: press a shortcut and then the new keys, turn one off so the program in the terminal gets it, or reset it. A key that is already used is said before it moves. Your changes are kept in settings.json; keys.json is left as it is.
- Ctrl+Shift+G (Cmd+Shift+G on a Mac) goes to the agent that has waited for you longest; Ctrl+Shift+I / Cmd+Shift+I opens the inbox; Ctrl+Shift+H / Cmd+Shift+H labels what is on screen so you can copy it.
- Skill and MCP blocker, in Settings > 0x Modes and off by default: new or changed skills, agent files and MCP servers, and a project's own settings that start something, stay off until you allow them. When you first switch it on, you choose whether what you already have stays on or is held until you have looked. It works for Claude Code and Codex started in a Hyper-0x ADE terminal. Codex is checked when it starts; Codex plugins and your own Codex hooks aren't covered. "Check skills when an agent starts" moved there as "Only warn me", and Profile shows how many were blocked. The block log of what was put on hold or stopped, and why, can be opened in both places.
- A notice in the app when a skill or MCP server is put on hold, with "Keep blocked", "Show details" and "Allow". Profile shows separate totals for "Blocked" and "Warnings", each with its own list.
- "Save report" writes what was blocked to one HTML file on this device. A held skill can be reviewed as a cleaned copy, and a held MCP server can be allowed with only the tools you choose.
- If the blocker is switched off or its decisions are changed outside the app, they are put back and the app asks whether to keep the blocker on.
- Several agents that need you, or finish, within two seconds make one notice after the first.
- Pavii Memory: Claude Code remembers past decisions and fixes in new Claude tabs on this computer. One switch in Settings > 0x Modes, off by default. It needs Node.js 20 or newer and a model: your own API key or a local model. Setup downloads about 0.9 GB once and takes about 1.6 GB of disk. Notes are stored on this computer, and each project has its own. The text of your sessions, with known secret formats hidden, goes to the model you choose. Hindsight is the engine under it. Closing all terminals stops the engine too; keeping them running keeps it.
- Report bug, at the bottom of the sidebar: send what went wrong with screenshots and the last log lines, and get a report number.
- Shift+Left and Shift+Right select text in the line you are typing; on Windows and Linux, Ctrl+C copies a selection and otherwise stops the program as before. The first Ctrl+C after selecting with these keys never stops the program, even when there was nothing to copy.

### Fixed

- A change to settings.json or keys.json made right after another one is no longer missed.
- An agent is no longer shown as idle, or announced as finished, while its sub-agent still works or waits for an answer, and an app update counts it as working.
- Linux: the connection to the desktop can no longer stop answering because of a deadlock in the zbus library (now 5.19.3).

## [0.1.61] - 2027-01-01

One window, even after a fast double start. Closing can free your memory, and opening brings your terminals back. Bundles h0x-core 0.1.36.

### Added

- Closing the app with terminals running on this computer asks: close all terminals, or keep them running. Your choice can be remembered, and is changed in Settings, Look, General.
- When you open the app again, the three terminals you used last start by themselves. The others start when you open their tab or press Continue. Agent conversations continue and shells open in their folder.

### Fixed

- Confirmations, such as "Close space?" and the question when you close the app, show their text again.
- On the first start, the keys reach the welcome, not the terminal behind it.
- The note about damaged saved spaces is shown once, and says that your terminals come back.
- In a confirmation, Tab and Shift+Tab reach "Remember my choice" and every button.
- The Medium logo in the welcome is no longer cut off.
- An agent conversation open on another computer no longer counts as open here: Resume all agents, saving a workspace and restoring one keep it.
- Saving a workspace no longer fails while one of its terminals is not listed yet.
- `app.quit --remember true` remembers the answer.
- A very deeply nested text is shown as plain text at once, instead of holding the window while it is read.
- On Windows, a task given to an agent that is a .cmd or .bat file arrives as written, with characters such as & and %. Line breaks still become spaces.
- Running install.sh again checks the signature of h0x-core's installer before running it. An h0x-core older than 0.1.9 cannot check, so it is left as it is.
- An update waiting to be installed, or an h0x runtime beside the app, is used only if your account or an administrator put it there.
- Starting the app twice within a moment opens one window and brings it to the front. Before, two windows could open.
- Opening the app by hand in the moment an update restarts it no longer looks like a failed update, which could bring the old version back.
- Restoring a workspace opens every pane beside the one it was saved with, on the same computer.
- Pointing at a link in a terminal of another computer no longer looks for that computer's folder here.
- On Windows, a folder or file link that leads to a network share is no longer opened or looked into by the Files panel or by links in a terminal.
- A folder on another computer is no longer treated as a folder of this one by the Files panel and by mods.
- The note that tells an agent which files you edited leaves out invisible characters in their names.
- A mail link opens with its recipients, subject and text only.
- Holding Ctrl (Cmd on macOS) over a link shows where it goes.
- A line with hidden or invisible text has no Copy button.
- On Windows the app starts on a computer without Microsoft's Visual C++ package. Before, it did not open there.
- With no space open, a new terminal or agent from the + menu, the command palette or a key starts a space. Before, it failed with "no space yet".
- `h0x-ade do` run inside a terminal, without a target, acts on that terminal's own pane, tab or space. Before, `pane.close` could close the pane you were looking at.
- Ctrl/Cmd+W in What's new, Feedback or another of the app's windows closes that window, not the terminal behind it.
- `h0x-ade do` keeps text such as `--name 1234` or `--name true` as text.
- On macOS and Windows, the click that brings the window to the front only picks the pane. Before, it could answer an agent's question.
- Moving the mouse over a terminal that another window also shows no longer takes over its size.
- On Windows, Ctrl+J makes a new line in programs such as Codex.
- Pasting text with Windows line ends no longer adds an empty line after every line.
- A keys.json saved with a byte order mark is read again.
- Win98 theme: text in panels and fields can be read again (it was black on black). Terminals stay black. A theme can set `terminal_background`.
- The find field can be read in the Neo Brutalism and Soft Pop themes.
- A damaged message from h0x-core can no longer make the app reserve gigabytes of memory; the app connects again.
- A change to your spaces, tabs or splits that can't be saved, on a full disk for example, stays on screen and is saved later. Before, it jumped back.
- Workspaces says "Saved" only once the workspace is on the disk. A setting that can't be saved stays in use, says so, and is saved as soon as that works.
- Changing the zoom keeps what you changed in settings.json by hand, and the settings of a newer version.
- If your saved spaces and tabs are damaged, the app says so and where the old file is kept. Before, it opened empty without a word.
- A damaged accounts, activity or shared data file is put aside, and the app says where. A mistake in settings.json, keys.json, programs.json or a layout is shown once.
- If h0x-core can't save your terminals, the app says why, and again when it works.
- Tokens and cost are not counted twice when the disk is full.
- Turning off start at login says so if Windows does not allow it.
- Resume all closes an old pane only after its agent is there, and never one where another program runs.
- A conversation that is open already is shown instead of opened a second time, and each saved agent keeps its own conversation.
- Restoring a workspace names the agents that came back without their earlier conversation. Saving one says when a conversation could not be found.
- Removing a worktree on Windows looks for new changes again before it closes the space.
- Removing a worktree that has changes also says when a submodule has commits that aren't pushed, before anything is lost.
- A new worktree or a restored workspace on this computer starts its program here, also while another computer is shown.
- The Windows setup file installs everything h0x-core needs for worktrees, and adds it to an older install.
- Token Saver off is off in every terminal, also for a Claude typed by hand.
- An agent started in a split finds the same programs as one started in a new tab.
- Start at login keeps working after a Homebrew update.
- A failed h0x-core update no longer holds back the next version.
- A short connection problem is no longer remembered as "agent not installed": the app says that it could not check.
- Changes says when its list may be old, and reads again when files change while it loads.
- Downloads that stop moving end with a message; slow ones have an hour instead of ten minutes.
- A shell profile or a git hook that leaves a program running no longer holds up the start or a commit.
- When h0x-core stops answering, the app says so and can restart it. Your programs keep running.
- A mod that starts a task while it draws no longer ends the app.
- Very deeply nested Markdown or HTML, and a text the reader fails on, are shown as plain text instead of ending the app.
- A panel no longer waits for ever for an answer that cannot be read.
- Files and Changes keep refreshing after a slow load was cut off, after a change of folder, and after many folders.
- The tab bar no longer shows an error when there are many tabs.
- An event message from h0x-core that never ends no longer fills memory: after 16 MB the app subscribes again.
- Output for closed terminals is no longer kept in memory.
- A burst of status changes plays one attention sound at a time, not one over another.
- On Linux, the temporary sound folder is checked before each use and made again if its rights changed.
- `h0x-ade ls` and `h0x-ade do` write unusual control characters in names as `\u00XX`, so your terminal does not act on them.

### Changed

- "How did you find Hyper-0x?" also offers LinkedIn, YouTube, Substack and Medium, each answer has a small icon, and they can be picked with the keyboard.
- Failure reports blank folder paths more completely: paths with spaces, inside quotes or brackets, or after `@`, `:` or `file://`, and folders whose name only starts like your home folder's.
- Sign-in: connections that send nothing no longer keep the browser's answer out, and a browser tab left over from an earlier attempt is told that the attempt has ended.
- Sign-in on macOS: the sign-in link is given to the browser without appearing in the list of running programs.

## [0.1.56] - 2026-12-31

Clearer messages, small windows, and no question about the core after an install. Bundles h0x-core 0.1.34.

### Fixed

- Merging a worktree while a session still runs in it now says that the merge is done, that its folder is still there and why. Before, it only said that the folder could not be removed.
- Send feedback fits in a small window: Cancel and Open issue stay in sight and the text between scrolls. No window inside the app opens larger than the app itself.
- A fresh install no longer says that a newer h0x-core is ready: with automatic updates on it goes in by itself, without a question.
- Settings > Info says the same thing in both places: the switch is for usage data, failure reports are always sent.

## [0.1.55] - 2026-12-30

Sessions side by side: what an agent starts opens beside it. More speech models, and a clean uninstall. Bundles h0x-core 0.1.33.

### Added

- A session that an agent starts opens beside it: the main session on the left, the others in a column on the right, from the fourth on as tabs. The keyboard, the zoom and the tab on screen stay as they are, and a session opens as a tab if a pane would be narrower than 50 columns or lower than 10 rows. Such a pane closes 10 seconds after its session has finished and reported, unless you have used it; the session keeps running and stays in the list. Ctrl+Shift+S (Cmd+Shift+S on a Mac) shows only the main session and brings the others back. Settings has switches for the split and for closing, and a choice of layout: main on the left, equal grid or columns.
- New session from here, in the menu of a pane and of a row of the agents list: pick an agent, give it a name and a task, and in a git project its own copy of the files. Rename in a row's menu names a session, with or without a pane. The list shows each session's own name, its branch when it differs, and its last report when you point at it.
- Uninstall: `install.sh --uninstall`, `install.ps1 -Uninstall` and the Windows Setup uninstaller remove the app, h0x-core and h0x. Your settings and sessions stay unless you ask for them to go.
- A sixth speech model for voice typing: Cohere Transcribe 2 Nano (14 languages, 528 MB).
- TinyASR by Telegram Messenger, three small models for voice typing (about 32 to 39 MB) for English/Spanish/Italian/Portuguese, Hindi/Marathi/Urdu and Tamil/Telugu/Kannada/Malayalam; it finds the language by itself.
- If a speech model can't be downloaded from Hugging Face, it is now fetched from our copy on GitHub. It is the same file and passes the same check.

### Changed

- The voice typing bar has a settings gear at its right end, always in sight, in place of the "Change shortcut" button that showed only under the pointer. Settings > 0x Modes has the same gear beside the voice typing switch.
- Mods can no longer import `crypto`. The mods' FPS overlay (`gpui-fps`) and six rare image formats (EXR, DDS, QOI, farbfeld, HDR, TGA) are gone too, so the app uses fewer third-party libraries.
- The first screen and the welcome window have clear, solid cards and stronger text, and the first screen is dark in dark mode.
- Crash and failure reports are sent in the form PostHog's error tracking reads, so the same error is counted together. They carry the same content as before, and their error text now also loses e-mail addresses, the private parts of links, and your user name.

### Fixed

- On Windows and Linux, an update no longer moves or deletes files that are not Hyper-0x ADE's: the app updates only in a folder of its own and says so otherwise, and the Windows installer asks for an empty folder.
- Linux and Windows: installing or uninstalling no longer deletes files you put in the app's folder. They are kept, in a `.your-files` folder beside it when the folder goes.
- Linux and Mac: installing the app again also updates an older h0x-core, and on a Mac it finds a copy in either Applications folder.
- Windows: the app's update of h0x works when the app was started from an h0x pane, and says why it failed.
- Voice typing now hears very quiet speech with the Moonshine and Cohere models.
- Fixed a crash when a pane gets wider.
- Windows: install and update work with user names outside the system's language.
- Windows: with the mouse wheel set to scroll one screen at a time, scrolling in a terminal no longer freezes the app.
- A power cut can no longer leave a settings or layout file empty.
- On Linux, a message from another program can no longer cut the app off from D-Bus or use up its memory (RUSTSEC-2026-0740).
- Double-clicking a tab renames it, instead of sometimes closing it and ending its terminal.
- A file with a very long line no longer freezes the editor; the end of such a line is shown without colors.
- One wrong value in settings.json no longer makes the app drop the whole file and ask for the Terms at every start: only that setting is at its default. If the file cannot be read at all, the first screen says so and where it is.
- Settings → Info → Send feedback opens the feedback form.
- The Windows 98 start screen goes away if you change the layout while it is starting.
- The update note no longer covers buttons: it waits while a window is open and sits above the Commit button in Changes.
- The Install and How to use buttons in Settings have their normal width, and the Profile page fits a small window at large zoom.
- Pointing at a web link now shows its address.
- Being offline no longer counts as a failed update in failure reports, and the same update failure is sent at most once a day.
- While the app waits for the browser sign-in you can copy the link, open it again or skip, the wait is now 15 minutes, and Settings > Profile says in plain words why a sign-in failed.

## [0.1.54] - 2026-12-29

A small update that makes updating reliable. Bundles h0x-core 0.1.31, like 0.1.53.

### Fixed

- Updating the app now also updates an older h0x-core by itself, and your terminals keep running. Before, the update could go back to the old version after a minute.

## [0.1.53] - 2026-12-28

Safer links and folders, and a corrected privacy sentence. Bundles h0x-core 0.1.31, which asks before a remote answer goes to a program it does not know.

### Changed

- `Ctrl`+click (`Cmd`+click on a Mac) on a file opens documents and pictures of well-known types in their usual app and text files in the editor. Every other file, videos and archives included, is shown in its folder. The Files panel follows the same rule.
- The Files, Changes and Spaces panels read a project with git without starting helper programs named in the project's own settings. Git LFS works as before. Changes inside a submodule no longer mark it as changed; a submodule on another commit still shows.

### Fixed

- Settings → Info now says correctly what stays on your computer and what is sent. Sharing works as before: it is on by default and you can turn it off there.
- The app uses 24 fewer third-party libraries, and four withdrawn library versions are replaced. On Linux, a system message with parts the app does not know no longer ends its connection to the desktop.

## [0.1.52] - 2026-12-27

A new name: HyperOx is now Hyper-0x ADE, by Buckleson. Also a clearer privacy page, a sharing switch that never looks back, and quieter updates. Bundles h0x-core 0.1.30.

### Changed

- HyperOx is now called Hyper-0x ADE. File names, commands, your settings and the entry in the Start menu and Applications still read as before, so there is nothing to set up again.
- Updates of the app, h0x-core and h0x come only from the public hyper-0x repositories.
- The privacy text says plainly what usage analytics contains: it is on by default, includes the text of prompts you type to agents, and is linked to your account when you are signed in. You can turn it off in Settings → Info.
- The Mac installer window is titled Hyper-0x ADE, and the names under its icons are easy to read.

### Fixed

- Nothing you type while "Share usage analytics" is off is sent later, also not after you turn it on again or restart the app.
- On Windows, an update no longer removes the uninstaller. If an earlier update already removed it, run the new setup once to get it back.
- After an update the app no longer says that it "has been launched".
- Trying the app with a separate home folder no longer changes the icon of your normal app's notifications.

### Removed

- The Android download link, which led to a missing page. Pairing a phone in its browser stays.

## [0.1.51] - 2026-12-25

Voice typing: talk, and your words are typed into the terminal. Also a faster Spaces list and long names that no longer push buttons out. Bundles h0x-core 0.1.29.

### Added

- Voice typing, off by default. Turn it on in Settings → 0x Modes and choose a speech model; it is downloaded only when you press Download. Speech is turned into text on your computer; the audio is not sent anywhere. The words are typed like any others, so a prompt you dictate to an agent is covered by usage analytics like a typed one. On Linux it needs the `libasound2` package.
- Press `Ctrl+Shift+M` (`Cmd+Shift+M` on a Mac) to start and again to stop; in Settings → Voice you can choose hold to talk or automatic instead, and change the shortcut.
- Your words show on a small bar while you speak, and each phrase is typed when you pause. `Enter` stops and sends; `Esc` drops what is not typed yet. If you type there yourself meanwhile, the rest waits until you stop.
- Drag the bar anywhere in the window and it stays there. Double-click it to put it back.
- The welcome screen now introduces agent security: Safe agents, skill checks and masking a session before you share it. It says that Safe agents is off until you turn it on.

### Changed

- The Spaces list draws two to three times faster with many spaces.
- The welcome screen says more clearly what happens to your h0x sessions when you try HyperOx: nothing is moved or deleted.

### Fixed

- When a setting can't be saved, Settings says why instead of silently going back.
- Long names of layouts, fonts, machines, agents, tabs, branches and menu entries stay on one line and no longer push buttons out of view.
- Settings → Machines explains problems in plain words, such as "Update h0x-core to manage machines."
- "open-source notices" in Info no longer looks like a link; it never was one.

## [0.1.50] - 2026-12-23

The notch island is set aside for now. Everything else from 0.1.49 stays. Bundles h0x-core 0.1.29.

### Changed

- The sign-in screen and Settings → Profile now mark the observability engine and blockchain security for PII masking as coming soon. They were listed as part of an account, but neither is built yet.

### Removed

- The collapsed notch island and its settings. It will come back in a later release. Blocked agent calls still show on the agent's shield badge and in a notification.

## [0.1.49] - 2026-12-20

Agent security for everyone, a notch island with agent counts, notifications that open the right terminal, and an updater that tells you why an update couldn't download. Bundles h0x-core 0.1.29.

### Added

- Agent security is free for everyone: the Security page no longer needs an enterprise plan.
- When the Safe agents guard blocks a call, the agent shows a shield badge with the number of blocked calls (⛨ N, up to 999+), the island counts it, and a notification says so.
- Settings → Profile: a security card with blocked, flagged and warned counts and a "Show all" list of every logged call, with the skill, package, program or website each call touched.
- Settings → Profile, "This session": review the active Claude Code session with atif-scan's detectors, or save a copy with keys, emails and home folders masked before you share it. Both run offline on this machine.
- The collapsed notch island shows agent counts at a glance.

### Fixed

- Desktop notifications carry the HyperOx logo, and clicking one opens HyperOx at that terminal.
- The updater checks for free disk space before it downloads (it needs about 600 MB on the install drive). Settings → Updates now says why an update couldn't be checked or downloaded instead of failing silently.

## [0.1.48] - 2026-12-17

Restart an agent without losing its conversation, desktop notifications that pop up over other windows, and agent cost on Profile. Bundles h0x-core 0.1.28.

### Added

- Restart agent (terminal menu and command palette, for an idle agent): stops the agent and resumes the same session in the same terminal, for example after Claude Code says "Update installed · Restart to update". If it can't be done safely, nothing is typed and HyperOx says why.
- Settings → Profile: agent cost and tokens per agent and model, off until you turn on "Track agent cost and tokens". The numbers stay on this machine.
- Settings → Sounds: a "Desktop notifications" switch (on by default).

### Fixed

- When an agent finishes or needs you and HyperOx isn't in front, a system notification now pops up instead of only playing a sound. On Windows this needs the Start-menu shortcut that this installer creates.
- Settings start fewer h0x-core processes.

## [0.1.47] - 2026-12-17

Browser login for the web panel. Bundles h0x-core 0.1.26. Also carries everything in 0.1.46, which was tagged but never published.

### Added

- Settings → Remote: browser login for the web panel, with a username, a password and an authenticator code, plus ten one-time recovery codes.

### Fixed

- When Windows is low on memory, HyperOx no longer shows a blocking "unable to start correctly" box; it retries starting h0x-core quietly and says plainly if it still can't.

## [0.1.46] - 2026-12-14

Agent security (Enterprise preview) and runtime updates for HyperOx installed on another drive. Bundles h0x-core 0.1.25.

### Added

- Settings → Security: Safe agents checks the commands Claude Code runs in HyperOx (Enterprise).
- Settings → Security: check skills and MCP servers for risky content (Enterprise).

### Fixed
- HyperOx keeps an h0x runtime installed beside it up to date itself, instead of reporting a failed runtime update.

## [0.1.45] - 2026-12-06

The phone panel's Cloudflare link stays up longer. Bundles h0x-core 0.1.24.

### Fixed

- The phone panel's Cloudflare link stays up for 24 hours instead of 1.

## [0.1.44] - 2026-12-06

Phone pairing QR fixes. Bundles h0x-core 0.1.24.

### Fixed

- The pairing QR code is drawn on whole screen pixels, so phones can read it at 125% and other display scalings.
- Pair phone recognises a phone panel that a restart left as a plain shell, and starts a fresh one.

## [0.1.43] - 2026-12-06

Pairing QR code, new file and update fixes. Bundles h0x-core 0.1.24.

### Fixed

- New files in the Files panel open in the editor right away, including .env files.
- The phone pairing QR code shows again after HyperOx restarts, with a "Generating QR code…" placeholder while it is being made.
- New tabs no longer open inside HyperOx's own install folder, and a failed update names any tab that is still there.

## [0.1.42] - 2026-12-05

Pair your phone in one step, a macOS sign-in fix, and a clearer Token Saver. Bundles h0x-core 0.1.24.

### Added

- Pair phone: Settings > Remote shows a QR code and link to pair the HyperOx phone app, over the same Wi-Fi, Tailscale, Cloudflare or your VPS.

### Changed

- 0x Modes explains what Token Saver counts while it shows 0 tokens saved.

### Fixed

- On macOS, signing in no longer loses your session when the Keychain refuses to save it; HyperOx keeps it in a protected file instead.

## [0.1.41] - 2026-12-02

Per-terminal auto-resume, HyperOx Worktrees in the Worktree dialog, live tokens saved, and a privacy fix for usage. Bundles h0x-core 0.1.23.

### Added

- A per-terminal auto-resume toggle, and an option to start HyperOx at login.
- The Worktree dialog now uses HyperOx Worktrees: create, switch, merge and remove.
- Tokens saved update live, with a Refresh button in 0x Modes and Profile.

### Changed

- Visual polish across the app.
- Every Claude launch records its session through the core, and Token Saver and your other settings now apply to every claude in a HyperOx terminal, including one you type yourself.
- The "across N big outputs" text is gone from the tokens saved display.

### Fixed

- Usage only covers sessions HyperOx started.
- Several stability fixes across terminals and windows.

## [0.1.40] - 2026-11-24

Privacy and stability fixes, updates that go through on Windows, and less CPU in the background. Bundles h0x-core 0.1.21.

### Changed

- HyperOx uses less CPU while its window is in the background, and the sign-in animation is calmer.
- Heavy terminal output no longer makes the window stop responding.
- Mouse, paste and drag-and-drop in terminals work more reliably, with clearer feedback when you drop or paste files.
- Underline styles and colours show correctly, and text lines up better across fonts.
- Spaces, tabs and the worktree dialog handle long names, unusual folder names and bare repositories.

### Fixed

- Updates on Windows: HyperOx no longer blocks its own folder, and a failed update now says why instead of "no update is ready yet".
- Agents start correctly from more shells, including fish and PowerShell.
- No usage data is recorded or sent until you have agreed to the Terms and Privacy Policy.
- Rewriting a settings file keeps its private file permissions.
- Previewing a special file (such as a pipe) can no longer hang the app, and files read from another machine are size-limited.
- Saving a space keeps settings that this version does not know about.
- Mods and layouts with dots in their names work, and a few rare crashes are fixed.
- Security updates for third-party libraries.

## [0.1.39] - 2026-11-23

Beta launch: Terms and Privacy at sign-in, a Tokens card, and the phone panel through Tailscale. Bundles h0x-core 0.1.19.

### Added

- A Tokens card on your Profile, and a required Terms and Privacy Policy checkbox at sign-in.
- Settings → Remote → Phone / web panel can be reached through Tailscale.

### Changed

- Beta analytics now include agent usage and prompts with secrets removed; see the Privacy Policy.
- Token Saver is now on by default; you can turn it off in Settings → 0x Modes. Your Profile shows whether it is on.
- A new look for the sign-in screen.
- HyperOx uses almost no CPU or GPU while its window is minimized.

### Fixed

- Smart routing no longer loses the task for some Claude routes.
- A security update for a third-party library.

## [0.1.38] - 2026-11-20

New files and folders, and the Android app. Bundles h0x-core 0.1.18 (Token Saver fixes).

### Added

- The Files panel header has New File, New Folder, Refresh and Collapse All buttons, like VS Code. New File and New Folder ask for the name in a row inside the selected folder (or next to the selected file, or at the top), refuse empty, invalid and existing names, and work on remote machines too. Esc cancels.
- Settings → Machines has a Mobile app block: scan a QR code (or use Download APK) to get the HyperOx Android app. Google Play and the App Store show as coming soon.

## [0.1.37] - 2026-11-20

0x Modes: Token Saver. Bundles h0x-core 0.1.17.

### Added

- Settings → 0x Modes, a home for optional power-ups you can turn on or off. The first is Token Saver, which helps your agents use fewer tokens. The page shows the tokens saved and what they are worth. Security, ZK Proofs and Observability are coming soon.

## [0.1.36] - 2026-11-18

Workspaces save the whole window. Bundles h0x-core 0.1.16.

### Changed

- Workspaces now save the whole window: every space on every machine with its tabs, splits, running agents and sessions, and which space and tabs were shown. Restoring brings them all back, skips spaces on a machine that is not connected, and shows the saved space and tabs. Saves from before still restore. Mods get `trees()` (every space's tabs).

## [0.1.35] - 2026-11-17

One-click installers. Bundles h0x-core 0.1.16.

### Added
- Downloads for the website: `HyperOx-Setup-x64.exe` (Windows installer, no admin, with h0x-core included) and `HyperOx-macos-aarch64.dmg`. The installers now point at the public releases page.

## [0.1.34] - 2026-11-14

Save your workspaces and a new welcome. Bundles h0x-core 0.1.16.

### Added
- A Workspaces button at the top right saves the space you're in (its tabs, panes, folders and running agents) and brings it back later. Keep up to 5.

### Changed
- A new glass welcome screen with tiles and new icons, centred in the window.

## [0.1.33] - 2026-11-14

The activity graph lines up on every display. Bundles h0x-core 0.1.16.

### Fixed
- Settings > Profile: on displays scaled above 100%, hovering the activity graph showed a day up to two weeks earlier than the one under the pointer, the month names drifted past the grid, and today's square couldn't be hovered. Every square, label and hover now uses the same positions, hovering outside the grid shows nothing, and the day's details always stay inside the panel.

## [0.1.32] - 2026-11-14

A new welcome, your activity at a glance, and a cleaner developer look. Bundles h0x-core 0.1.16.

### Added
- Settings > Profile shows your agent activity on this computer as a graph of the last year, one square per day in your theme's colours. Hover a day for its minutes, sessions and tokens.

### Changed
- A new sign-in screen: a frosted card in your theme, what signing in turns on, the Pavii and Buckleson links, and a calm band of falling code at the bottom (still when your system asks for less motion). The window can't be maximised.
- Profile, Info and the welcome pages have a cleaner developer-tool look: short state tags, key hints and one set of line icons.

### Fixed
- The sign-in screen follows your light or dark theme, and its keys keep working after you click a button.

## [0.1.31] - 2026-11-14

Agents one key away, three new themes, and files that open in their own app. Bundles h0x-core 0.1.16.

### Added
- Ctrl+Shift+1-9 open a new session of an agent in its own tab: 1 Claude Code, 2 Codex, 3 OpenCode, 4 Gemini CLI, then your own. They work on every keyboard layout.
- Settings > Agents: add, edit or remove your own agents and command-line tools. The + menu and the command palette list them with their keys.
- Three dark themes: Sodium, Voltage and Phosphor.
- HyperOx keeps a private record of your daily agent activity on this computer (never sent anywhere), ready for the activity graph.

### Changed
- New installs start with the darkmatter theme in dark mode.

### Fixed
- Clicking a video, image, PDF or other non-text file in the Files panel opens it in its default app; programs are only shown in their folder, never run.
- Ctrl+click on a file name keeps the file open at its line, even right after a fresh install.
- The welcome pages always open at the top.
- Clearer notices when an agent isn't installed, and the update notice no longer covers What's new.

## [0.1.30] - 2026-11-14

Signing in finishes on pavii.tech, and a round of polish. Bundles h0x-core 0.1.16.

### Changed
- After you sign in or sign up, the browser comes back to pavii.tech to say you're done (you can close the tab), and HyperOx celebrates with confetti.

### Fixed
- The copy chip copies a whole command even when it wraps onto the next line, and copying the screen keeps wrapped lines whole.
- Quoted file names with spaces, like "my notes.md", are links.
- The onboarding page that picks your panels no longer hides them just by being opened.
- The Files header always shows the file name.
- The HyperOx 98 look keeps the drive letter in titles, and its settings labels are easier to read.

## [0.1.29] - 2026-11-13

Smoother terminals, one-click copy, and OpenCode in onboarding. Bundles h0x-core 0.1.16.

### Added
- Onboarding can install the free OpenCode CLI in the background; a notice says how to run it when it's done.
- A copy button on each terminal's header copies your selection, or the whole visible screen. Copy and Paste are now first in the right-click menu, and a "Copied ✓" chip confirms every copy.
- Hover a command line in a terminal to copy just the command, without its prompt.
- Ctrl+click opens `file.rs:12` at line 12, Windows paths like `C:\project\main.rs`, paths from the project root, and files like `Makefile` and `Dockerfile`.

### Changed
- The mouse wheel scrolls terminals smoothly, and the scrollbar is easier to see and grab: it widens under the pointer, and clicking its track jumps a page.

### Fixed
- A selection no longer stays on screen after the terminal is cleared.
- Copied text uses Windows line endings on Windows.
- The welcome no longer comes back after it was closed.

## [0.1.28] - 2026-11-13

Sign in when you want to. Bundles h0x-core 0.1.16.

### Added
- "Skip sign-in" on the welcome screen. HyperOx works fully on this computer without an account; signing in turns on token saving, the observability engine and blockchain security for PII masking, and phone or Telegram pairing. Your choice is remembered.
- Settings → Profile: sign in, see your account, switch accounts, sign out, or remove an account from this computer. The HyperOx logo menu and the Remote page now open it.

### Fixed
- Your account's email now shows for Google and GitHub sign-ins.
- With analytics turned off, signing in no longer sends anything to analytics.
- The welcome window fits smaller screens.

## [0.1.27] - 2026-11-13

Signing in works. Bundles h0x-core 0.1.16.

### Fixed
- Signing in no longer fails after the browser step with "Couldn't reach Pavii". HyperOx now uses its own desktop key to confirm the sign-in.

### Changed
- A new, light welcome screen for signing in: "Welcome to HyperOx", your one-stop ADE for development, security and observability.

## [0.1.26] - 2026-11-13

Sign in with your Pavii account. Bundles h0x-core 0.1.16.

### Added
- Sign in to HyperOx with your Pavii account (Google, GitHub or email). HyperOx opens www.pavii.tech in your browser and you return with one click; the sign-in is kept encrypted on your computer and lasts 30 days offline.
- Several accounts can be signed in on one computer: switch between them, sign out, or remove one from this computer, from Settings → Info or the HyperOx logo menu.
- A redesigned Settings → Info page with your account, resources, partners and privacy in one place.
- Pairing a phone or Telegram needs a signed-in account.
- Hold the mouse over a file link in a terminal to see "Ctrl+click to open", and Ctrl+click file names like plan.md to open them in Files.

### Changed
- Usage analytics are linked to your HyperOx account ID once you're signed in (never your email).

### Fixed
- HyperOx finds its own runtime instead of another program named h0x.
- Settings → Updates says "Not checked yet." before the first check instead of showing an error.
- The welcome window closes properly.

## [0.1.25] - 2026-11-13

Updates that look after themselves, and a better to-do list. Bundles h0x-core 0.1.16.

### Added
- HyperOx keeps the app, the core and the runtime up to date by itself. The core and runtime update once no agent has worked for 2 minutes; the app updates when you quit. A short notice says what was updated.
- If a new version doesn't start properly, HyperOx goes back to the previous one by itself and tells you. A version that fails twice is skipped until a newer one comes out.
- Usage analytics and failure reports help us fix problems during the beta. Turn usage analytics off any time in Settings → Info; the "i" next to the switch explains exactly what is sent. Failure reports stay on.
- To-do: Undo and OK buttons after deleting a task (6 seconds), and drag tasks and sub-tasks to move them, including onto another task.
- Ctrl+click a file name in a terminal to open it: text, code and Markdown open in HyperOx, other files in your usual program.
- A one-time "How did you find HyperOx?" question at the end of the welcome.

### Fixed
- After double-clicking a to-do to edit it, typing goes straight into the box.

## [0.1.24] - 2026-11-12

Read long to-do tasks in full. Bundles h0x-core 0.1.15.

### Added

- Click a task or sub-task in the to-do list to see its whole text over several lines; click it again to go back to one line. Double-click still edits it.

## [0.1.23] - 2026-11-12

A sharper logo and image paste on Windows. Bundles h0x-core 0.1.15.

### Fixed

- The HyperOx logo at the top left is sharp in every theme and follows the theme's text colour.
- On Windows, Ctrl+V with a screenshot on the clipboard now works in a terminal: the image is saved as a file and its path is pasted, so Claude Code and other agents attach it.

## [0.1.22] - 2026-11-12

A sturdier to-do list. Bundles h0x-core 0.1.15.

### Fixed

- A to-do save that fails retries by itself (after 5 s, growing to once a minute) instead of waiting for your next change.
- A save interrupted halfway recovers by itself instead of blocking further saves.
- Notes or front matter above a list's `# Title` stay above it, and a `# comment` inside front matter is no longer taken as the list name.
- The Congratulations pop-up now follows what was actually saved, also when another program edits the list at the same time.
- Big lists save faster.

## [0.1.21] - 2026-11-12

New themes, a nicer to-do list and Telegram you can navigate. Bundles h0x-core 0.1.15.

### Added

- Six new themes in Settings → Look: Amber Minimal, Candyland, Claymorphism and Darkmatter (dark), Soft Pop and Neo Brutalism (light). The existing themes stay.
- Telegram: the bot's menu button lists its commands; `/menu`, `/sessions` and `/projects` (your saved spaces) let you pick a session and type into it, with the same safety checks as `/send`.

### Changed

- The to-do list: ticking a task ticks its steps and ticking the last step ticks the task; done items are struck through; tasks are written in a handwritten font (Patrick Hand); a progress bar, card rows and friendlier empty and all-done states.
- Telegram pairing: the bot token saves itself when you paste it (or press Enter), pairing sits right beside it, the `/pair` code is large with a Copy button, and a How to use list explains the commands.
- In light themes the top-left logo is a dark tile with the white mark.

### Fixed

- To-do lists: deleting, switching, creating and renaming a list, and starting a new index, no longer fail with "cx is no longer valid"; a rename no longer stops saving; the Enter that closes a box no longer reopens it.

## [0.1.20] - 2026-11-11

A to-do list. Bundles h0x-core 0.1.14. (0.1.19 was tagged but never published: a flaky test stopped its release.)

### Added

- **To-do** next to Files and Changes, or `Ctrl+Shift+J` (`Cmd+Shift+J` on macOS): several lists, tasks with steps, a folded "Completed" section, and undo for deletes.
- Keyboard first: arrows move, `Space` ticks, `Enter` edits, `N` adds, `Tab`/`Shift+Tab` make a step or a task, `Alt+↑/↓` reorder.
- Finishing the last open task shows a small Congratulations pop-up with an optional Celebrate.
- Lists are Markdown files in the app's folder (`todo/`), the same in every space; agents can update them and the panel follows along. A list holds up to 64 KB (about 2,900 tasks).
- Settings → Look can hide the to-do list; your lists are kept.

## [0.1.18] - 2026-11-11

A new Info page. Bundles h0x-core 0.1.14.

### Changed

- Settings → Info is redone: HyperOx, what it is, an installation guide and documentation, feedback (coming soon), built by Team Pavii, with Buckleson as security and blockchain partner, and the versions in use.

### Security

- Mods installed by a person can no longer use the names reserved for the app's own pages.

## [0.1.17] - 2026-11-11

A clean start from the terminal. Bundles h0x-core 0.1.14.

### Changed

- Typing `h0x-ade` in a terminal shows only `HyperOx started in <folder>.` and then gives the terminal back: no log lines follow, you can keep using the terminal or close it, and HyperOx keeps running.
- macOS and Linux: HyperOx runs on its own after a terminal launch instead of inside that terminal.

## [0.1.16] - 2026-11-11

Open HyperOx where you are. Bundles h0x-core 0.1.14.

### Added

- Typing `h0x-ade` in a terminal opens HyperOx in that terminal's folder: the window shows a space for the folder (an existing one is reused) with its terminal there. The terminal says `HyperOx started in <folder>.` and a "HyperOx has been launched" notification appears.
- When HyperOx is already open, `h0x-ade` brings the window to the front and opens the folder in it, then gives the terminal back.

### Changed

- Opening HyperOx from the Start menu, Desktop, Dock or file manager works as before.

### Fixed

- Windows: the window no longer risks running out of stack space while it opens.

## [0.1.15] - 2026-11-11

Security release from the final QA round. Bundles h0x-core 0.1.14.

### Security

- Terminal engine updated to Ghostty 1.4.0, which fixes two terminal-escape security issues (GHSA-jqr7, GHSA-w9q4).
- The mods script engine is updated to QuickJS-ng 0.16.2, which fixes known memory-safety bugs.
- Installers only download over https from the official release pages, install the core version this app was tested with, and check the app archive's signature before unpacking it. The setup screen installs the core with its signature check on, and no longer suggests piping a script into your shell.

### Changed

- The Info link points to Buckleson (https://github.com/buckleson).
- On a first run the automatic update check waits until the welcome screen is closed. "Check now" and turning the check off work as before.
- Mods' commands find h0x-core on their own PATH; the app no longer changes its own PATH while running.

## [0.1.14] - 2026-11-10

Performance release. Bundles h0x-core 0.1.13 (opt-in `keep_awake` in core's config.toml).

### Changed

- Scrollback per pane is a setting (Settings → Look → Terminal, 1,000 to 100,000 lines; default unchanged at 10,000). Wide panes and long wrapped lines keep fewer lines than the number set.
- Mods pause their timers while the window is minimized or hidden, and catch up when it's back; a visible but unfocused window keeps updating.
- Smaller release builds (thin link-time optimization, stripped symbols).

### Fixed

- Settings never overwrites a settings.json it can't read (it used to replace it with a single key, losing your other settings); a settings file with a byte-order mark loads.

## [0.1.13] - 2026-11-09

Fixes ported from upstream herdr-app, hardened and tested. Bundles h0x-core 0.1.11.

### Changed

- When h0x-core is installed but fails to start, the app shows its error with a Retry button instead of the install screen; a core that never answers is stopped after 20 seconds.
- Add machine prints the exact command to run, quoted for PowerShell on Windows and for your shell elsewhere.
- Mods reuse their code across copies, fixing a slow memory leak that eventually stopped all mods; an edited mod still asks for your OK, and old code versions are released.
- Layouts can choose the notifications mod; `pane.swap` swaps panes by id.

### Fixed

- A terminal that ends or can't be reached keeps its place in the layout.
- Replays wait for the pane's size, so long lines are no longer cut.
- Ctrl+W (Cmd+W) closes the open dialog, not the terminal behind it.
- The app only uses an h0x-core at an absolute path, never one in the current folder or on a relative PATH entry.
- Add machine shows its instructions when h0x-core is missing on the other machine.
- Layouts from another machine can no longer choose your notification or terminal-menu mods.

## [0.1.12] - 2026-11-09

Security release from the second audit (Cloudflare security-audit tool).

### Changed

- Mods you added yourself may ask for your OK once more: the check now covers every file a mod can run, mods can no longer load their helper files as code, and a mod with more than 20,000 files or 512 MiB is refused.
- Files dropped or pasted into a terminal are quoted for the shell actually running there (PowerShell, cmd, fish, POSIX shells); behind ssh, tmux or similar, unsafe names are refused.

### Fixed

- Layouts from another machine can no longer load images from network shares or crash the app.
- Pasted images go to a private temporary folder.
- The Files panel's git calls no longer run repository hooks; the app's control socket uses your account's SID.

### Requires

- h0x-core 0.1.10.

## [0.1.11] - 2026-11-09

Security release from a full audit.

### Changed

- Settings → Look → Terminal: "Let programs copy to the clipboard" is off by default (programs could otherwise replace your clipboard with a command you might paste).
- Settings → Updates: "Check for updates automatically" (on by default); "Check now" always works.
- Settings → Remote shows the phone panel's warning about who delivers the page.
- Mods you added that pull in code from a git repository no longer run; fonts load only from mods you allowed.
- Updates install exactly the files that were verified.

### Fixed

- Reading a file on a remote Windows machine can no longer run a command, and network-share paths are refused there.
- Pasted text can no longer leave paste mode; dropped paths with curly quotes, `-`, `@` or `,` are quoted correctly for PowerShell.
- The app's control socket is limited to your account and SYSTEM, with request size and time limits.
- Sessions "Reveal" refuses paths Explorer would split; worktree submodule paths must stay inside the repository; panel git commands run without external diff or text conversion.
- The notification sound is written to a private temporary folder.

### Requires

- h0x-core 0.1.9.

## [0.1.10] - 2026-11-08

### Changed

- Settings → Remote: the Telegram bot token is deleted from disk right after it is handed to the core, and any leftover from an interrupted save is removed first.

### Requires

- h0x-core 0.1.8: the phone panel is end-to-end encrypted, and bridge secrets are kept in the system's secret store. Phones paired with an older version must scan the QR code once more.

## [0.1.9] - 2026-11-08

### New

- Settings → Remote: connect Telegram (paste the bot token, pair your account) and start the phone web panel with a QR code, on the same Wi-Fi, through a Cloudflare tunnel or through your own VPS. It also lists paired devices and recent activity, and has Lock, Unlock and Unpair.

### Fixed

- The Files panel previews text files again in every folder of a space, instead of showing "Cannot preview this file". When a preview fails, it now says why.

### Requires

- h0x-core 0.1.7.

## [0.1.8] - 2026-11-08

### New

- A small "Beta" label next to the HyperOx name.
- Ctrl+Shift+Q quits on Windows and Linux.
- Includes upstream fixes: kept sub-agents listed once (with their busy word), confirm dialogs sized to content with rounded corners, pane navigation while zoomed, find highlighting wide characters, a second rename press closes the prompt, Linux window decorations and input-method fixes.

### Requires

- h0x-core 0.1.6, which adds remote control via Telegram and a phone web panel.

## [0.1.7] - 2026-11-06

### Changed

- Lower idle CPU: hidden Files and Changes panels stop polling git, panels redraw only when something changed, and the Sessions panel reuses its rows.

## [0.1.6] - 2026-11-05

### New

- Sessions panel: browse past Claude Code, Codex and OpenCode sessions for each space. The ⋯ menu offers Resume, Resume in new tab, Pin, Rename, Copy resume command, Show file and Delete (Remove from HyperOx, or move to the Recycle Bin/Trash). Spaces show a count badge.
- Save a layout and restore it together with its agents; "Resume all agents" brings them back after a reboot.
- Rotating HyperOx busy words while an agent works.
- Windows 98 theme: HyperOx wording, logo and banner.

### Fixed

- Tasks with quotes or several lines reach the agent intact on Windows.
- Requires h0x-core 0.1.5.

## [0.1.5] - 2026-11-05

### New

- Includes upstream 0.1.13 improvements: find in a terminal's screen and scrollback, a draggable scrollbar on terminal panes, and terminal.scroll for mods and agents.

### Fixed

- The command palette keeps scrolling past group titles and shows ⌘ only on macOS.
- Sidebar rail items sit centred on one line, and the changes list fills the panel and scrolls through every changed file.
- The settings dialog draws its rounded background, and long theme names stay inside their cards.
- Escape reaches the program when the terminal has focus, and the keyboard returns to the focused pane when a stack shows its tab again.
- Faster agent and worktree rendering.
- Windows terminal links open in the default browser or mail app, still limited to web and mail addresses.
- Requires h0x-core 0.1.4.

## [0.1.4] - 2026-11-05

### Fixed

- The HyperOx logo shows again in the sidebar header and in What's new.

## [0.1.3] - 2026-11-05

### New

- New icon: the HyperOx mark on a white rounded tile, so it shows on dark taskbars, docks and the welcome screen.

### Fixed

- Lower idle CPU: the update status is rebuilt only when something changes.
- Requires h0x-core 0.1.3 (faster terminal output).

## [0.1.2] - 2026-11-05

### Fixed

- Security: a remote machine's layout can no longer place panels that start programs on this computer.
- Terminal links refuse Windows network-object paths and URLs with characters Windows Explorer splits on.
- Update signatures are tied to the exact file they sign.
- Update notes now load (releases publish a signed changelog).
- Requires h0x-core 0.1.2, which fixes remote-machine boundaries.

## [0.1.1] - 2026-11-05

### New

- Updates and the core installer are signed (minisign) and checked before they are installed.
- Mods that did not ship with HyperOx ask once before they run.

### Fixed

- Downloads happen only over HTTPS from GitHub's release hosts.
- Terminal links open only web and mail addresses; files are shown in their folder, never launched.
- Mods may only use your home folder, the HyperOx folder and your space folders.
- The control socket and the app home are private to you on Linux and macOS.
- Agent notes drop control characters from file names.
- Screenshots must be .png files.
- Security updates for dependencies (rustls, quinn-proto, zstd, tokio).

## [0.1.0] - 2026-11-04

### New

- First HyperOx release.
