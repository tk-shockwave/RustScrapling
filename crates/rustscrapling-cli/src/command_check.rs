//! Test support: check command lines the CLI prints (skills, hints, recovery
//! commands) against its clap definitions, so that none names a command, flag or
//! value that no longer exists (#482, #512).

const BINS: [&str; 2] = ["rscr ", "rustscrapling "];

/// The command tree the binary parses with.
pub(crate) fn cli() -> clap::Command {
    let mut root = <crate::cli_args::Cli as clap::CommandFactory>::command();
    root.build();
    root
}

/// Checks every variant of one command line, binary name included.
pub(crate) fn check(root: &clap::Command, line: &str) -> Result<(), String> {
    expand_alternatives(&tokenize(line))
        .into_iter()
        .try_for_each(|args| check_example(root, args).map_err(|why| format!("`{line}`: {why}")))
}

/// `rscr ...` command lines inside inline code spans, cut at a following pipe.
pub(crate) fn examples(template: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for code in template.split('`').skip(1).step_by(2) {
        let mut rest = code;
        while let Some(pos) = BINS.iter().filter_map(|bin| rest.find(bin)).min() {
            let line = &rest[pos..];
            if pos > 0 && !rest[..pos].ends_with(' ') {
                rest = &line[BINS[0].len()..];
                continue;
            }
            let end = line.find(" | ").unwrap_or(line.len());
            out.push(&line[..end]);
            rest = &line[end..];
        }
    }
    out
}

/// Whitespace split that keeps quoted values (with their quotes) as one token.
fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(q) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                current.push(c);
            }
            None if c.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn is_placeholder(token: &str) -> bool {
    token.starts_with(['<', '"', '\'', '{'])
}

/// Expands `[opt]`, `<a|b>` and `--x|--y` notation into concrete argument lists.
/// Lowercase alternatives inside `<a|b>` are literals (subcommands, values);
/// anything else in angle brackets, such as `<cmd>`, stays a placeholder.
/// `<URL>` becomes a real URL so the `rscr <URL>` shorthand is exercised.
fn expand_alternatives(tokens: &[String]) -> Vec<Vec<String>> {
    let mut variants: Vec<Vec<String>> = vec![Vec::new()];
    for token in tokens.iter().skip(1) {
        let choices: Vec<String> = if token.starts_with('"') || token.starts_with('\'') {
            vec![token.clone()]
        } else {
            let bare = token.trim_matches(|c| c == '[' || c == ']');
            let angled = bare.strip_prefix('<').and_then(|b| b.strip_suffix('>'));
            let inner = angled.unwrap_or(bare);
            let alternation = inner.contains('|');
            inner
                .split('|')
                .map(|alt| {
                    let literal = alt
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
                    if alt == "URL" {
                        "https://example.com/".to_string()
                    } else if angled.is_some() && !(alternation && literal) {
                        format!("<{alt}>")
                    } else {
                        alt.to_string()
                    }
                })
                .collect()
        };
        variants = variants
            .into_iter()
            .flat_map(|prefix| {
                choices.iter().map(move |choice| {
                    let mut next = prefix.clone();
                    next.push(choice.clone());
                    next
                })
            })
            .collect();
    }
    variants
}

/// Walks the clap tree the way the binary would after `preprocess_args`.
fn check_example(root: &clap::Command, args: Vec<String>) -> Result<(), String> {
    let mut raw: Vec<std::ffi::OsString> = vec!["rscr".into()];
    raw.extend(args.into_iter().map(Into::into));
    let args: Vec<String> = crate::ai_ergonomics::preprocess_args(raw)?
        .into_iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let mut cmd = root;
    let mut path = vec!["rscr".to_string()];
    let mut iter = args.iter().map(String::as_str).peekable();
    while let Some(token) = iter.next() {
        if token == "..." || token == "--" {
            return Ok(());
        }
        let found = if let Some(long) = token.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            if name == "help-json" || name == "help" {
                continue;
            }
            cmd.get_arguments()
                .find(|a| {
                    a.get_long() == Some(name)
                        || a.get_all_aliases().is_some_and(|al| al.contains(&name))
                })
                .map(|a| (a, inline))
                .ok_or_else(|| format!("`{}` has no flag --{name}", path.join(" ")))?
        } else if let Some(short) = token.strip_prefix('-').filter(|s| s.len() == 1) {
            let c = short.chars().next().unwrap_or_default();
            cmd.get_arguments()
                .find(|a| a.get_short() == Some(c))
                .map(|a| (a, None))
                .ok_or_else(|| format!("`{}` has no flag -{c}", path.join(" ")))?
        } else {
            if cmd.has_subcommands() {
                if let Some(sub) = cmd.find_subcommand(token) {
                    path.push(sub.get_name().to_string());
                    cmd = sub;
                    continue;
                }
                if cmd.get_positionals().next().is_none() {
                    if is_placeholder(token) {
                        return Ok(());
                    }
                    return Err(format!("`{}` has no subcommand `{token}`", path.join(" ")));
                }
            }
            continue;
        };
        let (arg, inline) = found;
        let values = arg.get_num_args().unwrap_or_else(|| 0.into());
        let possible = arg.get_possible_values();
        let value = match inline {
            Some(v) => Some(v),
            None if values.min_values() > 0 => iter.next(),
            None if values.takes_values() => {
                iter.next_if(|v| possible.iter().any(|p| p.matches(v, false)))
            }
            None => None,
        };
        if let Some(v) = value.filter(|v| !is_placeholder(v) && !possible.is_empty()) {
            if !possible.iter().any(|p| p.matches(v, false)) {
                return Err(format!(
                    "`{}` --{} does not accept `{v}`",
                    path.join(" "),
                    arg.get_long().unwrap_or_default()
                ));
            }
        }
    }
    Ok(())
}

/// Hints, doc comments and help text live in the sources, so a renamed command
/// shows up here whichever error path prints it.
#[test]
fn commands_quoted_in_the_sources_match_clap_definitions() {
    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let src = entry.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    let root = cli();
    let mut checked = 0;
    let mut problems = Vec::new();
    for file in files {
        if file.ends_with("command_check.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for (number, line) in source.lines().enumerate() {
            let line = line.replace("\\\"", "\"");
            for example in examples(&line) {
                checked += 1;
                if let Err(why) = check(&root, example) {
                    let file = file.strip_prefix(crates).unwrap().display();
                    problems.push(format!("{file}:{}: {why}", number + 1));
                }
            }
        }
    }
    assert!(checked > 60, "only {checked} commands found");
    assert!(
        problems.is_empty(),
        "the sources quote commands the CLI does not have:\n{}",
        problems.join("\n")
    );
}
