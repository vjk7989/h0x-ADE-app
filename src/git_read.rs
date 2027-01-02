//! Git reads the app runs by itself (the Files, Changes and Spaces panels):
//! background reads start no helper programs from the project's settings.
//! Pure over a runner, so it works the same here and on another machine.

use std::collections::BTreeSet;

/// Options before the subcommand: no index lock, no fsmonitor command, submodules
/// shown as commits only, and no fetching (a read never fetches missing objects).
#[rustfmt::skip]
pub const BASE: [&str; 21] = [
    "--no-optional-locks",
    "-c", "core.fsmonitor=false",
    "-c", "diff.autoRefreshIndex=false",
    "-c", "diff.submodule=short",
    "-c", "protocol.allow=never",
    "-c", "protocol.ext.allow=never",
    "-c", "protocol.file.allow=never",
    "-c", "protocol.git.allow=never",
    "-c", "protocol.http.allow=never",
    "-c", "protocol.https.allow=never",
    "-c", "protocol.ssh.allow=never",
];

/// The filters `git lfs install` writes: a project may set these.
const LFS_COMMANDS: [&str; 8] = [
    "git-lfs clean -- %f",
    "git-lfs clean %f",
    "git-lfs smudge -- %f",
    "git-lfs smudge %f",
    "git-lfs smudge --skip -- %f",
    "git-lfs smudge --skip %f",
    "git-lfs filter-process",
    "git-lfs filter-process --skip",
];

const UNSAFE: &str = "this project's git settings can't be read safely";

/// Exit code, stdout, stderr.
type Output = (i32, String, String);

struct Setting<'a> {
    project: bool,
    key: &'a str,
    value: &'a str,
}

/// Runs `git <args>` as a background read. `git` runs git with the arguments it is given.
pub fn run(args: &[String], mut git: impl FnMut(&[String]) -> Result<Output, String>) -> Result<Output, String> {
    let sub = args.first().map(String::as_str).unwrap_or_default();
    if !matches!(sub, "status" | "diff" | "log" | "for-each-ref" | "rev-list" | "rev-parse" | "symbolic-ref" | "remote") {
        return Err(format!("readOnly runs git status, diff, log, for-each-ref, rev-list, rev-parse, symbolic-ref and remote only, not {sub:?}"));
    }
    // Every other form of `remote` writes or fetches.
    if sub == "remote" && args.len() > 1 {
        return Err("readOnly runs git remote only to list the names".into());
    }
    let rest = &args[1..];
    if checks_signatures(sub, rest) {
        return Err(format!("readOnly git {sub} takes no signature and no named format: git would start a program for it"));
    }
    let mut full = BASE.map(String::from).to_vec();
    // The other three read refs and names only: no setting makes them start a program.
    if !matches!(sub, "rev-parse" | "symbolic-ref" | "remote") {
        full.extend(overrides(&mut git)?);
    }
    if sub == "log" {
        // `-m` must not redo a merge, which starts the project's merge drivers; paths stay readable.
        full.extend(["-c", "log.diffMerges=separate", "-c", "core.quotePath=false"].map(String::from));
    }
    full.push(sub.to_owned());
    // A dirty submodule would be read with its own settings, which `-c` does not reach.
    if matches!(sub, "status" | "diff" | "log") {
        full.push("--ignore-submodules=dirty".into());
    }
    let off: &[&str] = match sub {
        "diff" => &["--no-ext-diff", "--no-textconv"],
        "log" => &["--no-show-signature", "--no-ext-diff", "--no-textconv"],
        _ => &[],
    };
    for &flag in off {
        if !rest.iter().take_while(|a| *a != "--").any(|a| a == flag) {
            full.push(flag.into());
        }
    }
    // A patch always names its files `a/` and `b/` and shows the first commit, whatever the settings say.
    if sub == "log" && rest.iter().take_while(|a| *a != "--").any(|a| a == "-p") {
        full.extend(["--src-prefix=a/", "--dst-prefix=b/", "--root"].map(String::from));
    }
    // The project's `format.pretty` could ask for a signature; the caller's own format comes later and wins.
    if sub == "log" {
        full.push("--pretty=medium".into());
    }
    full.extend_from_slice(rest);
    git(&full)
}

/// Whether the arguments of a `log`, `rev-list` or `for-each-ref` would have git run gpg.
fn checks_signatures(sub: &str, rest: &[String]) -> bool {
    let mut options = rest.iter().take_while(|a| *a != "--");
    match sub {
        "log" | "rev-list" => options.any(|a| {
            // `%G?`, also with the `+`, `-` or space that git allows after the `%`.
            let signature = a.split('%').skip(1).any(|p| p.strip_prefix(['+', '-', ' ']).unwrap_or(p).starts_with('G'));
            // A format without `%` is a name, which the project's `pretty.<name>` may define.
            let named = a.strip_prefix("--format=").or_else(|| a.strip_prefix("--pretty="))
                .is_some_and(|f| !(f.is_empty() || f.starts_with("format:") || f.starts_with("tformat:") || f.contains('%')));
            signature || named || a == "--show-signature"
        }),
        // `%(signature)` in a format, or `signature` as the sort key.
        "for-each-ref" => options.any(|a| a.contains("signature")),
        _ => false,
    }
}

/// The `-c` options that switch off the programs the project's settings name.
fn overrides(git: &mut impl FnMut(&[String]) -> Result<Output, String>) -> Result<Vec<String>, String> {
    let mut config = |options: &[&str]| {
        let args: Vec<String> = BASE.iter().chain(["config"].iter()).chain(options).map(|a| a.to_string()).collect();
        git(&args)
    };
    let mut scoped = true;
    let (mut code, mut out, mut err) = config(&["--show-scope", "--list", "-z"])?;
    // Git before 2.26 has no --show-scope: every setting then counts as the project's.
    if code != 0 {
        scoped = false;
        (code, out, err) = config(&["--list", "-z"])?;
    }
    if code != 0 {
        return Err(err.trim().to_owned());
    }
    // A list cut at the exec output limit could miss a setting.
    if out.len() as u64 >= crate::mods::EXEC_OUTPUT {
        return Err(UNSAFE.into());
    }

    // `scope NUL key LF value NUL`; a key without a value has no LF.
    let mut fields = out.split_terminator('\0');
    let mut settings = Vec::new();
    while let Some(mut field) = fields.next() {
        let mut project = true;
        if scoped {
            project = !matches!(field, "system" | "global" | "command");
            field = fields.next().ok_or(UNSAFE)?;
        }
        let (key, value) = field.split_once('\n').unwrap_or((field, ""));
        settings.push(Setting { project, key, value });
    }

    // Git LFS starts the programs of a project's `lfs.extension.*` itself: then no filter runs.
    let extension = settings.iter().any(|s| s.project && s.key.to_ascii_lowercase().starts_with("lfs.extension."));
    let mut filters = BTreeSet::new();
    let mut protocols = BTreeSet::new();
    for s in &settings {
        // The middle part can hold dots and spaces.
        let Some((section, rest)) = s.key.split_once('.') else { continue };
        let Some((name, variable)) = rest.rsplit_once('.') else { continue };
        match (section, variable) {
            ("filter", "clean" | "smudge" | "process") if extension || (s.project && !LFS_COMMANDS.contains(&s.value)) => {
                filters.insert((name, s.key));
            }
            ("protocol", "allow") if s.project => {
                protocols.insert(name);
            }
            _ => {}
        }
    }
    // `-c` can't name a key with `=`, nor one that was not UTF-8.
    if filters.iter().map(|(name, _)| name).chain(&protocols).any(|name| name.contains(['=', char::REPLACEMENT_CHARACTER])) {
        return Err(UNSAFE.into());
    }

    let mut options = Vec::new();
    let mut set = |setting: String| options.extend(["-c".to_owned(), setting]);
    for (name, key) in &filters {
        // The person's own value stands in for the project's.
        let own = settings.iter().rev().find(|s| !extension && !s.project && s.key == *key);
        set(format!("{key}={}", own.map_or("", |s| s.value)));
        set(format!("filter.{name}.required=false"));
    }
    for name in protocols {
        set(format!("protocol.{name}.allow=never"));
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::{BASE, LFS_COMMANDS, Output, run};
    use crate::mods::EXEC_OUTPUT;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime};

    type Calls = Vec<Vec<String>>;

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn a_projects_filter_is_replaced_by_the_persons_own() {
        let mut calls = Vec::new();
        let list = "global\0filter.x.clean\nmine\0local\0filter.x.clean\ntheirs\0";
        super::run(&["diff".to_owned()], |args| {
            calls.push(args.to_vec());
            Ok((0, list.to_owned(), String::new()))
        })
        .unwrap();
        let tail = &calls[1][super::BASE.len()..];
        assert_eq!(tail, ["-c", "filter.x.clean=mine", "-c", "filter.x.required=false", "diff", "--ignore-submodules=dirty", "--no-ext-diff", "--no-textconv"]);
    }

    /// `run` over a git that answers its calls with `answers` in turn: the result and every call made.
    fn fake(args: &[&str], answers: &[(i32, &str, &str)]) -> (Result<Output, String>, Calls) {
        let mut calls = Calls::new();
        let result = run(&words(args), |args| {
            let (code, out, err) = answers[calls.len()];
            calls.push(args.to_vec());
            Ok((code, out.to_owned(), err.to_owned()))
        });
        (result, calls)
    }

    /// The options a read gets on top of `BASE` when git lists `list` (with scopes).
    fn options(list: &str) -> Vec<String> {
        let (result, calls) = fake(&["rev-list"], &[(0, list, ""), (0, "read", "")]);
        assert_eq!(result, Ok((0, "read".to_owned(), String::new())), "{list:?}");
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0][BASE.len()..], ["config", "--show-scope", "--list", "-z"]);
        let read = &calls[1];
        assert!(read.starts_with(&words(&BASE)) && read.ends_with(&words(&["rev-list"])), "{read:?}");
        read[BASE.len()..read.len() - 1].to_vec()
    }

    /// The project's settings can't be read safely: an error, and only the list was asked for.
    fn refused(list: &str) {
        let (result, calls) = fake(&["status"], &[(0, list, "")]);
        let start: String = list.chars().take(80).collect();
        assert_eq!(result, Err(super::UNSAFE.to_owned()), "{start:?}");
        assert_eq!(calls.len(), 1, "{start:?}");
    }

    #[test]
    fn only_system_global_and_command_settings_count_as_the_persons_own() {
        for scope in ["system", "global", "command"] {
            assert!(options(&format!("{scope}\0filter.x.clean\ntool\0")).is_empty(), "{scope}");
        }
        for scope in ["local", "worktree", "unknown", "submodule", "Global", ""] {
            assert_eq!(options(&format!("{scope}\0filter.x.clean\ntool\0")), ["-c", "filter.x.clean=", "-c", "filter.x.required=false"], "{scope:?}");
        }
    }

    #[test]
    fn all_three_filter_commands_are_switched_off_and_repeated_keys_only_once() {
        let list = "local\0filter.x.smudge\na\0local\0filter.x.process\nb\0local\0filter.x.clean\nc\0local\0filter.x.clean\nd\0local\0filter.x.required\ntrue\0";
        let got = options(list);
        for want in ["filter.x.clean=", "filter.x.smudge=", "filter.x.process="] {
            assert_eq!(got.iter().filter(|a| *a == want).count(), 1, "{want}: {got:?}");
        }
        assert!(got.iter().any(|a| a == "filter.x.required=false"), "{got:?}");
    }

    #[test]
    fn a_project_with_the_standard_lfs_commands_is_left_alone() {
        for command in LFS_COMMANDS {
            for variable in ["clean", "smudge", "process"] {
                assert!(options(&format!("local\0filter.lfs.{variable}\n{command}\0local\0filter.lfs.required\ntrue\0")).is_empty(), "{variable} {command}");
            }
        }
        // Close to the standard ones is not the standard ones.
        for command in ["git-lfs clean -- %f ", " git-lfs clean -- %f", "GIT-LFS clean -- %f", "git-lfs clean -- %f; tool", "git-lfs clean -- %f\ntool", "./git-lfs clean -- %f", "git-lfs", ""] {
            assert_eq!(options(&format!("local\0filter.lfs.clean\n{command}\0")), ["-c", "filter.lfs.clean=", "-c", "filter.lfs.required=false"], "{command:?}");
        }
    }

    #[test]
    fn a_replaced_value_goes_back_to_the_persons_last_one() {
        let list = "system\0filter.lfs.clean\ngit-lfs clean %f\0global\0filter.lfs.clean\ngit-lfs clean -- %f\0local\0filter.lfs.clean\ntool\0";
        assert_eq!(options(list), ["-c", "filter.lfs.clean=git-lfs clean -- %f", "-c", "filter.lfs.required=false"]);
        // A value can hold `=`, and the person's setting can come after the project's.
        let list = "local\0filter.x.clean\ntheirs\0command\0filter.x.clean\nmine --a=b \"c d\"\0";
        assert_eq!(options(list)[1], "filter.x.clean=mine --a=b \"c d\"");
        // Another key or another filter of the person's is not this one.
        let list = "global\0filter.x.smudge\nmine\0global\0filter.X.clean\nmine\0local\0filter.x.clean\ntheirs\0";
        assert_eq!(options(list), ["-c", "filter.x.clean=", "-c", "filter.x.required=false"]);
    }

    #[test]
    fn a_projects_lfs_extension_switches_every_filter_off() {
        let own = "global\0filter.lfs.clean\ngit-lfs clean -- %f\0system\0filter.y.process\nmine\0";
        for key in ["lfs.extension.up.clean", "lfs.Extension.Up.smudge", "LFS.EXTENSION.up.priority"] {
            assert_eq!(
                options(&format!("{own}local\0{key}\ntool\0")),
                ["-c", "filter.lfs.clean=", "-c", "filter.lfs.required=false", "-c", "filter.y.process=", "-c", "filter.y.required=false"],
                "{key}"
            );
        }
        assert!(options(&format!("{own}global\0lfs.extension.up.clean\nmine\0")).is_empty(), "the person's own extension");
        assert!(options(&format!("{own}local\0lfs.url\nhttps://example.com\0")).is_empty(), "another LFS setting");
    }

    #[test]
    fn filter_names_keep_their_dots_spaces_case_and_backslashes() {
        for name in ["My Tool.v1.2", ".", " ", r"C:\tools\x", "clean", "é"] {
            assert_eq!(
                options(&format!("local\0filter.{name}.clean\ntool\0")),
                ["-c".to_owned(), format!("filter.{name}.clean="), "-c".to_owned(), format!("filter.{name}.required=false")],
                "{name:?}"
            );
        }
    }

    #[test]
    fn names_an_option_cannot_carry_stop_the_read() {
        refused("local\0filter.a=b.clean\ntool\0");
        refused("local\0protocol.a=b.allow\nalways\0");
        refused("local\0filter.a\u{FFFD}b.process\ntool\0");
        // One good name first changes nothing.
        refused("local\0filter.a.clean\ntool\0worktree\0filter.=.smudge\ntool\0");
        // With an extension the person's filters are switched off too, so their names count.
        refused("global\0filter.a=b.clean\nmine\0local\0lfs.extension.up.clean\ntool\0");
        // Names that need no option are no reason to stop.
        assert!(options("local\0branch.a=b.merge\nx\0global\0filter.a=b.clean\nmine\0local\0filter.a=b.clean\ngit-lfs clean -- %f\0").is_empty());
    }

    #[test]
    fn an_empty_list_a_key_without_a_value_and_a_value_over_two_lines_are_read_right() {
        assert!(options("").is_empty());
        assert!(options("local\0core.bare\0local\0alone\0").is_empty());
        assert_eq!(options("local\0filter.x.clean\0"), ["-c", "filter.x.clean=", "-c", "filter.x.required=false"]);
        // A value's second line that looks like a setting is still a value.
        assert!(options("local\0alias.x\none\nfilter.x.clean\0").is_empty());
        // After it the next setting is found again.
        assert_eq!(options("local\0alias.x\none\ntwo\0local\0filter.x.clean\ntool\0").len(), 4);
    }

    #[test]
    fn a_list_that_ends_early_or_fills_the_output_limit_stops_the_read() {
        refused("local\0");
        refused("local");
        refused("global\0core.bare\ntrue\0local\0");
        let start = "global\0user.name\n";
        let long = |len: usize| format!("{start}{}\0", "a".repeat(len - start.len() - 1));
        let limit = EXEC_OUTPUT as usize;
        assert_eq!(long(limit).len(), limit);
        refused(&long(limit));
        refused(&long(limit + 1));
        assert!(options(&long(limit - 1)).is_empty(), "one byte under the limit is whole");
    }

    #[test]
    fn a_git_without_scopes_has_every_setting_counted_as_the_projects() {
        let list = "filter.x.clean\nmine\0filter.lfs.clean\ngit-lfs clean -- %f\0protocol.ext.allow\nalways\0";
        let (result, calls) = fake(&["rev-list"], &[(129, "", "error: unknown option `show-scope'"), (0, list, ""), (0, "read", "")]);
        assert_eq!(result.unwrap().1, "read");
        assert_eq!(calls[1][BASE.len()..], ["config", "--list", "-z"]);
        assert_eq!(calls[2][BASE.len()..], ["-c", "filter.x.clean=", "-c", "filter.x.required=false", "-c", "protocol.ext.allow=never", "rev-list"]);
        // The limit holds for this list too.
        let long = "a".repeat(EXEC_OUTPUT as usize);
        let (result, calls) = fake(&["rev-list"], &[(129, "", ""), (0, &long, "")]);
        assert!(result.is_err());
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn settings_that_cannot_be_listed_are_an_error_and_nothing_is_read() {
        let (result, calls) = fake(&["diff"], &[(129, "", "no scopes"), (128, "", "fatal: bad config line 1\n")]);
        assert_eq!(result, Err("fatal: bad config line 1".to_owned()));
        assert_eq!(calls.len(), 2, "{calls:?}");
        // Git that can't start or takes too long.
        let mut asked = 0;
        let result = run(&words(&["status"]), |_| {
            asked += 1;
            Err("cannot run git".to_owned())
        });
        assert_eq!((result, asked), (Err("cannot run git".to_owned()), 1));
    }

    #[test]
    fn a_protocol_the_project_allows_is_off_again() {
        assert_eq!(options("local\0protocol.ext.allow\nalways\0worktree\0protocol.my-tool.allow\nuser\0"), ["-c", "protocol.ext.allow=never", "-c", "protocol.my-tool.allow=never"]);
        assert!(options("global\0protocol.my-tool.allow\nalways\0local\0protocol.allow\nalways\0local\0protocol.version\n2\0").is_empty());
    }

    #[test]
    fn every_call_starts_with_the_base_options() {
        assert_eq!(BASE[..5], ["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "diff.autoRefreshIndex=false"]);
        for option in ["diff.submodule=short", "protocol.allow=never", "protocol.ext.allow=never", "protocol.file.allow=never"] {
            assert!(BASE.windows(2).any(|w| w == ["-c", option]), "{option}");
        }
        for sub in ["status", "diff", "log", "for-each-ref", "rev-list"] {
            let (result, calls) = fake(&[sub, "HEAD"], &[(0, "", ""), (0, "", "")]);
            assert!(result.is_ok() && calls.len() == 2, "{sub}: {result:?} {calls:?}");
            assert!(calls.iter().all(|c| c.starts_with(&words(&BASE))), "{calls:?}");
        }
    }

    #[test]
    fn rev_parse_and_symbolic_ref_read_no_settings() {
        for args in [&["rev-parse", "--show-toplevel"][..], &["symbolic-ref", "-q", "HEAD"], &["rev-parse"]] {
            let (result, calls) = fake(args, &[(1, "out", "err")]);
            assert_eq!(result, Ok((1, "out".to_owned(), "err".to_owned())), "the answer comes back as it is");
            assert_eq!(calls, [[&BASE[..], args].concat()]);
        }
    }

    #[test]
    fn reads_get_their_flags_once_and_paths_after_the_dashes_stay_paths() {
        let cases: [(&[&str], &[&str]); 6] = [
            (&["status"], &["status", "--ignore-submodules=dirty"]),
            (&["rev-list", "--count", "HEAD"], &["rev-list", "--count", "HEAD"]),
            (&["diff"], &["diff", "--ignore-submodules=dirty", "--no-ext-diff", "--no-textconv"]),
            (&["diff", "HEAD", "--no-ext-diff", "--no-textconv"], &["diff", "--ignore-submodules=dirty", "HEAD", "--no-ext-diff", "--no-textconv"]),
            (&["diff", "--no-textconv", "--", "a"], &["diff", "--ignore-submodules=dirty", "--no-ext-diff", "--no-textconv", "--", "a"]),
            (
                &["diff", "--", "--no-textconv", "--no-ext-diff"],
                &["diff", "--ignore-submodules=dirty", "--no-ext-diff", "--no-textconv", "--", "--no-textconv", "--no-ext-diff"],
            ),
        ];
        for (args, want) in cases {
            let (result, calls) = fake(args, &[(0, "", ""), (0, "", "")]);
            assert!(result.is_ok(), "{args:?}");
            assert_eq!(calls[1][BASE.len()..], *want, "{args:?}");
        }
    }

    #[test]
    fn anything_but_a_read_is_refused_before_git_starts() {
        let others: [&[&str]; 13] = [
            &[],
            &[""],
            &["commit", "-m", "x"],
            &["add", "-A"],
            &["config", "--list"],
            &["fetch"],
            &["diff-files"],
            &["Status"],
            &["status "],
            &["-C", "/r", "status"],
            &["-c", "core.fsmonitor=tool", "status"],
            &["--no-optional-locks", "status"],
            &["--", "status"],
        ];
        for args in others {
            let (result, calls) = fake(args, &[]);
            assert!(result.as_ref().is_err_and(|e| e.contains("readOnly")), "{args:?}: {result:?}");
            assert!(calls.is_empty(), "{args:?}: {calls:?}");
        }
    }

    #[test]
    fn a_log_has_every_program_switched_off_and_keeps_the_callers_format() {
        let (result, calls) = fake(&["log", "--format=%H%x00%s", "--"], &[(0, "", ""), (0, "", "")]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            calls[1][BASE.len()..],
            ["-c", "log.diffMerges=separate", "-c", "core.quotePath=false", "log", "--ignore-submodules=dirty", "--no-show-signature", "--no-ext-diff", "--no-textconv", "--pretty=medium", "--format=%H%x00%s", "--"]
        );
    }

    #[test]
    fn a_format_that_would_start_gpg_is_refused_before_git_starts() {
        for args in [
            &["log", "--format=%G?"][..],
            &["log", "--pretty=format:%h %+GS"],
            &["log", "--format=mine"],
            &["rev-list", "--format=%G?", "HEAD"],
            &["rev-list", "--pretty=mine", "HEAD"],
            &["log", "-1", "--show-signature"],
            &["remote", "update"],
            &["remote", "add", "x", "y"],
            &["for-each-ref", "--format=%(signature)"],
            &["for-each-ref", "--format", "%(*signature:grade)"],
            &["for-each-ref", "--sort=-signature"],
        ] {
            let (result, calls) = fake(args, &[]);
            assert!(result.as_ref().is_err_and(|e| e.contains("readOnly")), "{args:?}: {result:?}");
            assert!(calls.is_empty(), "{args:?}: {calls:?}");
        }
    }

    #[test]
    fn only_signatures_and_named_formats_are_refused_and_a_path_is_neither() {
        for args in [
            &["log", "--format="][..],
            &["log", "--format=%H%x00%an%x00%D"],
            &["log", "--pretty=tformat:x"],
            &["log", "--", "%G?", "--format=mine"],
            &["rev-list", "--pretty=format:%h", "HEAD"],
            &["for-each-ref", "--format=%(refname)%00%(upstream:track)", "refs/heads"],
            &["for-each-ref", "--", "refs/heads/signature"],
        ] {
            let (result, calls) = fake(args, &[(0, "", ""), (0, "", "")]);
            assert!(result.is_ok() && calls[1].ends_with(&words(&args[1..])), "{args:?}: {result:?}");
        }
        for args in [&["log", "--format=%H% GK"][..], &["log", "--format=%-G?"], &["log", "--pretty=tformat:%GG"], &["log", "-1", "--pretty=Medium2"], &["remote", "-v"], &["remote", ""]] {
            let (result, calls) = fake(args, &[]);
            assert!(result.is_err() && calls.is_empty(), "{args:?}: {result:?}");
        }
        let (result, calls) = fake(&["remote"], &[(0, "hub\n", "")]);
        assert_eq!(result, Ok((0, "hub\n".to_owned(), String::new())));
        assert_eq!(calls, [[&BASE[..], &["remote"]].concat()], "the names are listed without reading the settings");
    }

    // ---- with the real git ----

    const STATUS: [&str; 5] = ["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all"];
    const DIFF: [&str; 3] = ["diff", "HEAD", "--no-color"];

    /// A repository in a temp folder with spaces in its name. It sees no git settings of this machine;
    /// `person.cfg` stands in for the person's own.
    struct Repo(PathBuf);

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Repo {
        fn new(name: &str) -> Self {
            let repo = Self(std::env::temp_dir().join(format!("h0x git read {name} {}", std::process::id())));
            let _ = std::fs::remove_dir_all(&repo.0);
            std::fs::create_dir_all(repo.0.join("repo")).unwrap();
            std::fs::write(repo.0.join("person.cfg"), "").unwrap();
            repo.git(&["init", "-q"]);
            repo
        }

        /// One commit with these attributes, then `f.txt` changed to a text of the same length.
        fn changed(name: &str, attributes: &str) -> Self {
            let repo = Self::new(name);
            repo.write(".gitattributes", attributes);
            repo.write("f.txt", "aaaa\n");
            repo.commit(&[]);
            repo.edit("f.txt", "bbbb\n");
            repo
        }

        /// A file next to the repository, with forward slashes (git's shell reads it on Windows too).
        fn beside(&self, name: &str) -> String {
            self.0.join(name).to_str().unwrap().replace('\\', "/")
        }

        /// Plain git in the repository.
        fn raw(&self, args: &[String]) -> Output {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(self.0.join("repo"))
                .env("GIT_CONFIG_GLOBAL", self.0.join("person.cfg"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            (out.status.code().unwrap_or(-1), text(&out.stdout), text(&out.stderr))
        }

        /// A setup step: it must work.
        fn git(&self, args: &[&str]) -> String {
            let (code, out, err) = self.raw(&words(&[&["-c", "user.name=Test", "-c", "user.email=test@example.com"][..], args].concat()));
            assert_eq!(code, 0, "git {args:?}: {out} {err}");
            out
        }

        /// Everything committed; `folder` is `["-C", "sub"]` for a repository inside.
        fn commit(&self, folder: &[&str]) {
            self.git(&[folder, &["add", "-A"]].concat());
            self.git(&[folder, &["commit", "-q", "-m", "x"]].concat());
        }

        fn read(&self, args: &[&str]) -> Output {
            run(&words(args), |a| Ok(self.raw(a))).unwrap()
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join("repo").join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// Written with an old time of its own, so git has to look inside even when the length is the same.
        fn edit(&self, path: &str, text: &str) {
            static EDITS: AtomicU64 = AtomicU64::new(60);
            let age = Duration::from_secs(60 * EDITS.fetch_add(1, Ordering::Relaxed));
            self.write(path, text);
            let file = std::fs::File::options().write(true).open(self.0.join("repo").join(path)).unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
        }

        /// The helper: a shell command that notes it ran, then does `rest`.
        fn helper(&self, rest: &str) -> String {
            format!("echo ran >> '{}'; {rest}", self.beside("ran"))
        }

        /// Whether the helper ran since the last look.
        fn ran(&self) -> bool {
            std::fs::remove_file(self.0.join("ran")).is_ok()
        }

        /// Plain git starts the helper for `args`; `run` does not, and still shows the change.
        fn starts_no_helper(&self, args: &[&str], want: &str) {
            self.raw(&words(args));
            assert!(self.ran(), "plain git {args:?} starts the helper");
            let (code, out, err) = self.read(args);
            assert!(!self.ran(), "a background {args:?} starts no helper");
            assert_eq!(code, 0, "{args:?}: {err}");
            assert!(out.contains(want), "{args:?}: {out} {err}");
        }
    }

    #[test]
    fn a_clean_filter_named_by_the_projects_settings_is_not_started() {
        let repo = Repo::changed("clean", "*.txt filter=My.Tool\n");
        repo.git(&["config", "filter.My.Tool.clean", &repo.helper("cat")]);
        repo.git(&["config", "filter.My.Tool.required", "true"]);
        repo.starts_no_helper(&STATUS, " M f.txt\0");
        repo.starts_no_helper(&DIFF, "+bbbb");
    }

    #[test]
    fn a_filter_process_named_by_the_projects_settings_is_not_started() {
        let repo = Repo::changed("process", "*.txt filter=x\n");
        repo.git(&["config", "filter.x.process", &repo.helper("exit 1")]);
        repo.starts_no_helper(&STATUS, " M f.txt\0");
        repo.starts_no_helper(&DIFF, "+bbbb");
    }

    #[test]
    fn a_filter_from_an_included_file_or_the_worktrees_settings_is_not_started() {
        let repo = Repo::changed("include", "*.txt filter=x\n");
        let included = repo.beside("more.cfg");
        repo.git(&["config", "-f", &included, "filter.x.clean", &repo.helper("cat")]);
        repo.git(&["config", "include.path", &included]);
        repo.starts_no_helper(&STATUS, " M f.txt\0");

        let repo = Repo::changed("worktree", "*.txt filter=x\n");
        repo.git(&["config", "extensions.worktreeConfig", "true"]);
        repo.git(&["config", "--worktree", "filter.x.clean", &repo.helper("cat")]);
        repo.starts_no_helper(&STATUS, " M f.txt\0");
    }

    #[test]
    fn the_persons_own_filter_runs_in_place_of_the_projects() {
        let repo = Repo::changed("own", "*.txt filter=x\n");
        // With the person's filter the change is none: it writes the committed text.
        repo.git(&["config", "-f", &repo.beside("person.cfg"), "filter.x.clean", "sed s/bbbb/aaaa/"]);
        assert_eq!(repo.read(&STATUS), (0, String::new(), String::new()));
        repo.git(&["config", "filter.x.clean", &repo.helper("cat")]);
        assert_eq!(repo.read(&STATUS), (0, String::new(), String::new()));
        assert!(!repo.ran());
        repo.raw(&words(&STATUS));
        assert!(repo.ran(), "plain git starts the project's");
    }

    #[test]
    fn a_file_monitor_named_by_the_projects_settings_is_not_started() {
        let repo = Repo::changed("fsmonitor", "");
        repo.git(&["config", "core.fsmonitor", &repo.helper("false")]);
        repo.starts_no_helper(&STATUS, " M f.txt\0");
        repo.starts_no_helper(&DIFF, "+bbbb");
    }

    #[test]
    fn an_external_diff_named_by_the_projects_settings_is_not_started() {
        for key in ["diff.external", "diff.up.command"] {
            let repo = Repo::changed("external", "*.txt diff=up\n");
            repo.git(&["config", key, &repo.helper("true")]);
            repo.starts_no_helper(&DIFF, "+bbbb");
        }
    }

    #[test]
    fn a_text_converter_named_by_the_projects_settings_is_not_started() {
        let repo = Repo::changed("textconv", "*.txt diff=up\n");
        repo.git(&["config", "diff.up.textconv", &repo.helper("cat")]);
        repo.starts_no_helper(&DIFF, "+bbbb");
    }

    #[test]
    fn a_log_starts_no_program_the_projects_settings_name() {
        let repo = Repo::changed("log", "*.txt diff=up\n");
        // A commit that claims to be signed: git runs `gpg.program` to check it.
        let tree = repo.git(&["rev-parse", "HEAD^{tree}"]);
        repo.write("signed", &format!("tree {}\nauthor A <a@b> 1700000000 +0000\ncommitter A <a@b> 1700000000 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n AAAA\n -----END PGP SIGNATURE-----\n\nsigned\n", tree.trim()));
        let id = repo.git(&["hash-object", "-t", "commit", "-w", "signed"]);
        repo.git(&["update-ref", "HEAD", id.trim()]);
        std::fs::write(repo.0.join("gpg.sh"), format!("#!/bin/sh\n{}\n", repo.helper("exit 1"))).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(repo.0.join("gpg.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        repo.git(&["config", "gpg.program", &repo.beside("gpg.sh")]);
        repo.git(&["config", "log.showSignature", "true"]);
        repo.git(&["config", "format.pretty", "%G?"]);
        repo.git(&["config", "diff.external", &repo.helper("true")]);
        repo.git(&["config", "diff.up.textconv", &repo.helper("cat")]);
        // Git checks a signature on Unix through the script; Windows cannot start a script as gpg.
        if cfg!(unix) {
            repo.raw(&words(&["log", "-1"]));
            assert!(repo.ran(), "plain git starts gpg");
        }
        for args in [&["log", "-1"][..], &["log", "-1", "-p", "-m", "--first-parent", "--format=", "HEAD", "--"]] {
            let (code, _, err) = repo.read(args);
            assert_eq!(code, 0, "{args:?}: {err}");
            assert!(!repo.ran(), "a background {args:?} starts no program");
        }
    }

    // What the Changes panel reads by itself, in a project whose settings name a program wherever git takes one.
    #[test]
    fn the_branch_history_and_remote_reads_start_no_program() {
        let repo = Repo::new("panel");
        repo.write(".gitattributes", "*.txt merge=up diff=up filter=up\n");
        repo.write("f.txt", "a\n");
        repo.commit(&[]);
        let base = repo.git(&["symbolic-ref", "--short", "HEAD"]);
        repo.git(&["checkout", "-q", "-b", "topic"]);
        repo.write("f.txt", "topic\n");
        repo.commit(&[]);
        repo.git(&["checkout", "-q", base.trim()]);
        repo.write("f.txt", "main\n");
        repo.commit(&[]);
        // A merge that conflicted: to show it with "remerge", git merges again and starts the driver.
        repo.raw(&words(&["-c", "user.name=T", "-c", "user.email=t@e", "merge", "-q", "topic"]));
        repo.write("f.txt", "both\n");
        repo.commit(&[]);
        repo.git(&["update-ref", "refs/remotes/origin/topic", "topic"]);
        repo.git(&["remote", "add", "origin", "ext::sh -c ran"]);
        repo.git(&["config", "branch.topic.remote", "origin"]);
        repo.git(&["config", "branch.topic.merge", "refs/heads/topic"]);
        let helper = repo.helper("exit 1");
        for key in ["merge.up.driver", "diff.external", "diff.up.textconv", "diff.up.command", "filter.up.clean", "filter.up.process", "core.fsmonitor", "core.pager", "core.sshCommand", "core.askPass", "core.editor", "credential.helper", "remote.origin.uploadpack", "gpg.program", "interactive.diffFilter", "trailer.x.command"] {
            repo.git(&["config", key, &helper]);
        }
        for (key, value) in [("log.diffMerges", "remerge"), ("log.showSignature", "true"), ("format.pretty", "%G?"), ("pretty.mine", "%G?"), ("pager.log", "true"), ("pager.for-each-ref", "true")] {
            repo.git(&["config", key, value]);
        }
        let merge = repo.git(&["rev-parse", "HEAD"]);
        repo.ran();
        let reads: [(&[&str], &str); 9] = [
            (&["log", "-n51", "--format=%H%x00%an%x00%ct%x00%D%x00%P%x00%s%x00", "--"], merge.trim()),
            (&["log", "-1", "-p", "-m", "--first-parent", "--format=", "--no-color", merge.trim(), "--"], "+both"),
            (&["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(upstream)%00%(upstream:track)%00%(worktreepath)%00%(committerdate:unix)%00", "refs/heads", "refs/remotes"], "refs/heads/topic\0refs/remotes/origin/topic\0"),
            (&["for-each-ref", "--format=%(upstream:short)%00%(upstream:remotename)%00%(upstream:track)", "refs/heads/topic"], "origin/topic\0origin\0"),
            (&["for-each-ref", "--count=1", "--contains", merge.trim(), "refs/remotes"], ""),
            (&["rev-list", "--count", "HEAD"], "4"),
            (&["remote"], "origin\n"),
            (&["rev-parse", "-q", "--verify", "HEAD"], merge.trim()),
            (&["symbolic-ref", "-q", "--short", "HEAD"], base.trim()),
        ];
        for (args, want) in reads {
            let (code, out, err) = repo.read(args);
            assert_eq!(code, 0, "{args:?}: {err}");
            assert!(out.contains(want), "{args:?}: {out:?}");
            assert!(!repo.ran(), "a background {args:?} starts no program");
        }
    }

    #[test]
    fn a_patch_keeps_its_file_names_and_the_first_commit_whatever_the_settings_say() {
        let repo = Repo::new("patch");
        repo.write("f.txt", "a\n");
        repo.commit(&[]);
        repo.git(&["config", "log.showRoot", "false"]);
        repo.git(&["config", "diff.noprefix", "true"]);
        let (code, out, err) = repo.read(&["log", "-1", "-p", "-m", "--first-parent", "--format=", "HEAD", "--"]);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("diff --git a/f.txt b/f.txt"), "{out:?}");
    }

    #[test]
    fn a_read_updates_no_index_and_starts_no_hook() {
        let repo = Repo::changed("hook", "");
        let hook = repo.0.join("repo/.git/hooks/post-index-change");
        repo.write(".git/hooks/post-index-change", &format!("#!/bin/sh\n{}\n", repo.helper("true")));
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(hook.exists());
        // The committed text with another time: plain git notes the new time in its index.
        repo.edit("f.txt", "aaaa\n");
        assert_eq!(repo.read(&STATUS).1, "");
        assert!(!repo.ran());
        repo.raw(&words(&STATUS));
        assert!(repo.ran(), "plain git starts the hook");
    }

    #[test]
    fn a_repository_inside_is_not_read_with_its_own_settings_and_its_new_commit_still_shows() {
        let repo = Repo::new("inside");
        repo.git(&["init", "-q", "sub"]);
        repo.write("sub/.gitattributes", "*.txt filter=x\n");
        repo.write("sub/f.txt", "aaaa\n");
        repo.commit(&["-C", "sub"]);
        repo.commit(&[]);
        repo.git(&["-C", "sub", "config", "filter.x.clean", &repo.helper("cat")]);
        repo.edit("sub/f.txt", "bbbb\n");
        for args in [&STATUS[..], &DIFF[..]] {
            // Uncommitted changes in there are not shown.
            repo.starts_no_helper(args, "");
            assert_eq!(repo.read(args).1, "", "{args:?}");
        }
        repo.commit(&["-C", "sub"]);
        repo.ran();
        assert_eq!(repo.read(&STATUS).1, " M sub\0");
        assert!(repo.read(&DIFF).1.contains("+Subproject commit "));
        assert!(!repo.ran());
    }

    #[test]
    fn a_missing_object_is_an_error_and_not_fetched() {
        let repo = Repo::changed("missing", "");
        let id = repo.git(&["rev-parse", "HEAD:f.txt"]);
        let (folder, file) = id.trim().split_at(2);
        std::fs::rename(repo.0.join("repo/.git/objects").join(folder).join(file), repo.0.join("object")).unwrap();
        std::fs::write(repo.0.join("fetch.sh"), repo.helper("exit 1")).unwrap();
        // `ext::` splits its command at spaces; `% ` is a space inside a word.
        let url = format!("ext::sh {}", repo.beside("fetch.sh").replace('%', "%%").replace(' ', "% "));
        for (key, value) in [
            ("core.repositoryFormatVersion", "1"),
            ("extensions.partialClone", "origin"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.url", &url),
            ("protocol.allow", "always"),
            ("protocol.ext.allow", "always"),
        ] {
            repo.git(&["config", key, value]);
        }
        repo.raw(&words(&DIFF));
        assert!(repo.ran(), "plain git fetches the object");
        let (code, _, err) = repo.read(&DIFF);
        assert!(!repo.ran(), "a background diff fetches nothing");
        assert!(code != 0 && !err.is_empty(), "{code} {err}");
        // The status needs no old text.
        assert_eq!(repo.read(&STATUS).1, " M f.txt\0");
        assert!(!repo.ran());
    }

    #[test]
    fn a_normal_repository_reads_the_same_as_with_plain_git() {
        let repo = Repo::new("normal");
        let same = |args: &[&str]| {
            let read = repo.read(args);
            assert_eq!(read, repo.raw(&words(args)), "{args:?}");
            read.1
        };
        assert_eq!(same(&STATUS), "", "nothing in it yet");
        for path in ["a b.txt", "dir/ü.txt", "gone.txt", "old.txt", "same.txt"] {
            repo.write(path, "one\ntwo\n");
        }
        repo.commit(&[]);
        assert_eq!(same(&STATUS), "", "all committed");
        assert_eq!(same(&DIFF), "");

        repo.edit("a b.txt", "one\n2\n");
        repo.edit("dir/ü.txt", "one\nthree\n");
        repo.edit("same.txt", "one\ntwo\n");
        std::fs::remove_file(repo.0.join("repo/gone.txt")).unwrap();
        repo.git(&["mv", "old.txt", "new.txt"]);
        repo.write("staged.txt", "s\n");
        repo.git(&["add", "staged.txt"]);
        repo.write("new dir/x.txt", "x\n");
        let status = same(&STATUS);
        let mut entries: Vec<&str> = status.split_terminator('\0').collect();
        entries.sort_unstable();
        assert_eq!(entries.len(), 7, "{entries:?}");
        for want in [" M a b.txt", " D gone.txt", "D  old.txt", "A  new.txt", "A  staged.txt", "?? new dir/x.txt"] {
            assert!(entries.contains(&want), "{want}: {entries:?}");
        }
        assert!(same(&["diff", "HEAD", "--numstat", "-z"]).contains("1\t1\ta b.txt\0"));
        assert!(same(&["diff", "HEAD", "--no-ext-diff", "--no-textconv", "--no-color", "--", "a b.txt"]).contains("+2\n"));
        assert_eq!(same(&["rev-list", "--count", "HEAD"]), "1\n");
        same(&["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]);
        same(&["rev-parse", "--path-format=absolute", "--show-toplevel"]);
        assert!(same(&["symbolic-ref", "-q", "HEAD"]).starts_with("refs/heads/"));
    }

    #[test]
    fn a_git_lfs_project_reads_the_same_and_its_extensions_are_not_started() {
        if !std::process::Command::new("git").args(["lfs", "version"]).output().unwrap().status.success() {
            eprintln!("note: git lfs is not installed here, so the Git LFS test did not run");
            return;
        }
        let repo = Repo::new("lfs");
        repo.git(&["lfs", "install", "--local"]);
        repo.write(".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
        repo.write("b.bin", "aaaa\n");
        repo.commit(&[]);
        assert!(repo.git(&["show", "HEAD:b.bin"]).starts_with("version https://git-lfs"), "stored through Git LFS");
        // Only the time is new: Git LFS has to run to see that.
        repo.edit("b.bin", "aaaa\n");
        assert_eq!(repo.read(&STATUS).1, "");
        assert_eq!(repo.raw(&words(&STATUS)).1, "");
        repo.edit("b.bin", "bbbb\n");
        assert_eq!(repo.read(&STATUS).1, " M b.bin\0");
        assert_eq!(repo.raw(&words(&STATUS)).1, " M b.bin\0");
        assert_eq!(repo.read(&DIFF).1, repo.raw(&words(&DIFF)).1);

        repo.write(".git/helper.sh", &repo.helper("cat"));
        repo.git(&["config", "lfs.extension.up.clean", "sh .git/helper.sh"]);
        repo.git(&["config", "lfs.extension.up.smudge", "cat"]);
        repo.git(&["config", "lfs.extension.up.priority", "0"]);
        repo.starts_no_helper(&STATUS, " M b.bin\0");
    }
}
