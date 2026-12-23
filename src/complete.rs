//! Completion with the Tab key. The scripts are short and ask this program for suggestions, because a script that lists more
//! than 500 commands with their options would slow the shell down.

use clap::{Arg, ArgAction, Command};

pub const SHELLS: &[&str] = &["bash", "zsh", "fish", "powershell"];

/// The scripts run `bictl __complete COUNT WORDS...`, where COUNT is the number of words before the one to complete. Some shells
/// drop that one if it is empty.
pub const COMMAND: &str = "__complete";

const BASH: &str = r#"_bictl() {
    local IFS=$'\n'
    COMPREPLY=($(bictl __complete $((COMP_CWORD - 1)) "${COMP_WORDS[@]:1:COMP_CWORD}" 2>/dev/null | cut -f 1))
}
complete -o bashdefault -o default -F _bictl bictl
"#;

const ZSH: &str = r#"#compdef bictl
_bictl() {
    local line
    local -a items
    for line in "${(@f)$(bictl __complete $((CURRENT - 2)) "${(@)words[2,CURRENT]}" 2>/dev/null)}"; do
        [[ -n $line ]] && items+=("${${line%%$'\t'*}//:/\\:}:${line#*$'\t'}")
    done
    if (( $#items )); then
        # Without -o, zsh drops words that start with a hyphen; with it, all others.
        if [[ $words[CURRENT] == -* ]]; then
            _describe -o bictl items
        else
            _describe bictl items
        fi
    else
        _files
    fi
}
if [[ $funcstack[1] == _bictl ]]; then
    _bictl "$@"
else
    compdef _bictl bictl
fi
"#;

const FISH: &str = r#"function __bictl_complete
    set -l words (commandline -opc)
    set -e words[1]
    set -l word (commandline -ct)
    set -l items (bictl __complete (count $words) $words "$word" 2>/dev/null)
    if set -q items[1]
        printf '%s\n' $items
    else
        __fish_complete_path "$word"
    end
end
complete -c bictl -f -a '(__bictl_complete)'
"#;

const POWERSHELL: &str = r#"Register-ArgumentCompleter -Native -CommandName bictl, bictl.exe -ScriptBlock {
    param($word, $line, $cursor)
    $words = @($line.CommandElements | Select-Object -Skip 1 | Where-Object { $_.Extent.EndOffset -lt $cursor } | ForEach-Object {
        if ($_ -is [System.Management.Automation.Language.StringConstantExpressionAst]) { $_.Value } else { $_.Extent.Text }
    })
    & bictl __complete $words.Count @words "$word" 2>$null | ForEach-Object {
        $value, $help = $_ -split "`t", 2
        if (-not $help) { $help = $value }
        [System.Management.Automation.CompletionResult]::new($value, $value, 'ParameterValue', $help)
    }
}
"#;

pub fn script(shell: &str) -> &'static str {
    match shell {
        "bash" => BASH,
        "zsh" => ZSH,
        "fish" => FISH,
        _ => POWERSHELL,
    }
}

/// The answer to `__complete`: a line for each suggestion, with its description after a tab.
pub fn answer(root: &Command, args: &[String]) -> String {
    let Some((count, words)) = args.split_first() else { return String::new() };
    let count = count.parse().unwrap_or(0).min(words.len());
    let word = words.get(count).map_or("", String::as_str);
    suggest(root, &words[..count], word).into_iter().map(|(value, help)| format!("{value}\t{help}\n")).collect()
}

fn suggest(root: &Command, before: &[String], word: &str) -> Vec<(String, String)> {
    let mut command = root;
    // The option whose value comes next.
    let mut open: Option<&Arg> = None;
    let mut position = 1;
    for w in before {
        if open.is_some() {
            // bash splits --option=value into three words.
            if w != "=" {
                open = None;
            }
        } else if let Some(name) = w.strip_prefix("--") {
            open = options(root, command).find(|a| a.get_long() == Some(name)).filter(|a| takes_value(a));
        } else if let Some(short) = w.strip_prefix('-').filter(|s| s.chars().count() == 1) {
            open = options(root, command).find(|a| a.get_short() == short.chars().next()).filter(|a| takes_value(a));
        } else if let Some(c) = command.find_subcommand(w) {
            command = c;
        } else if !w.starts_with('-') {
            position += 1;
        }
    }

    let all: Vec<(String, String)> = if let Some(option) = open {
        values(option)
    } else if word.starts_with('-') {
        let list = options(root, command).filter(|a| !a.is_hide_set());
        let list = list.filter_map(|a| Some((format!("--{}", a.get_long()?), line(a.get_help()))));
        list.chain([("--help".into(), "Print help".into())]).collect()
    } else if command.has_subcommands() {
        command.get_subcommands().filter(|c| !c.is_hide_set()).map(|c| (c.get_name().into(), line(c.get_about()))).collect()
    } else {
        command.get_positionals().nth(position - 1).map(values).unwrap_or_default()
    };
    all.into_iter().filter(|(value, _)| value.starts_with(word)).collect()
}

fn options<'c>(root: &'c Command, command: &'c Command) -> impl Iterator<Item = &'c Arg> {
    let global = root.get_arguments().filter(move |_| !std::ptr::eq(root, command));
    command.get_arguments().chain(global).filter(|a| !a.is_positional())
}

fn takes_value(a: &Arg) -> bool {
    matches!(a.get_action(), ArgAction::Set | ArgAction::Append)
}

fn values(a: &Arg) -> Vec<(String, String)> {
    let list = a.get_possible_values();
    list.iter().filter(|v| !v.is_hide_set()).map(|v| (v.get_name().into(), line(v.get_help()))).collect()
}

/// The first line of a help text, short enough for a list.
fn line(help: Option<&clap::builder::StyledStr>) -> String {
    let text = help.map(|h| h.to_string()).unwrap_or_default();
    let text = text.lines().next().unwrap_or_default().replace('\t', " ");
    match text.char_indices().nth(100) {
        Some((end, _)) => format!("{}...", text[..end].trim_end()),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::Catalog, cli};

    #[test]
    fn suggests_commands_options_and_values() {
        let catalog = Catalog::load();
        let root = cli::build(&catalog);
        let names = |words: &[&str]| -> Vec<String> {
            let mut args = vec![(words.len() - 1).to_string()];
            args.extend(words.iter().map(|w| w.to_string()));
            answer(&root, &args).lines().map(|l| l.split('\t').next().unwrap().to_string()).collect()
        };
        assert_eq!(names(&["workb"]), ["workbook"]);
        assert_eq!(names(&["comp"]), ["completions"]);
        assert_eq!(names(&["workbook", "ref"]), ["refresh", "refresh-thumbnails"]);
        assert!(names(&[""]).len() > 40 && !names(&["_"]).contains(&COMMAND.to_string()));
        assert_eq!(names(&["workbook", "refresh", "--inc"]), ["--incremental"]);
        // Global options work everywhere, and their values are not commands.
        assert_eq!(names(&["workbook", "refresh", "--read"]), ["--read-only"]);
        assert_eq!(names(&["-o", "t"]), ["table"]);
        assert_eq!(names(&["workbook", "list", "--output", "=", "c"]), ["csv"]);
        assert_eq!(names(&["--profile", "workbook", "vie"]), ["view"]);
        assert_eq!(names(&["metadata", "lineage", "w"]), ["workbook"]);
        assert_eq!(names(&["completions", "p"]), ["powershell"]);
        // Nothing to suggest, so that the shell offers files.
        assert!(names(&["workbook", "publish", ""]).is_empty() && names(&["workbook", "refresh", "Sales", ""]).is_empty());
    }

    #[test]
    fn accepts_a_missing_last_word() {
        let catalog = Catalog::load();
        let root = cli::build(&catalog);
        assert!(answer(&root, &["1".into(), "workbook".into()]).contains("refresh\tRefresh the extracts"));
        assert_eq!(answer(&root, &[]), "");
    }
}
