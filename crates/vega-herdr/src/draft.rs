//! The draft in an agent's input box, read from its visible screen (Claude
//! Code, Codex, pi). Shared by vegad's pointer hold (plugins/post) and
//! `vega mux send` (plugins/mux), so neither types into a person's draft.

const PROMPTS: [char; 2] = ['❯', '›'];

/// What the user has typed in the input box on this screen (`pane read
/// --format ansi`): a pointer would join it and submit it.
#[derive(Debug, PartialEq)]
pub enum Draft {
    /// An empty input box.
    None,
    /// Text the relay can stash and type back: lines joined with `\n` (a
    /// soft wrap reads as a line break, which keeps the words).
    Text(String),
    /// Text the screen does not hold faithfully: a paste or image
    /// placeholder, or several lines outside Claude Code.
    Opaque,
    /// No input box this parser knows (another harness, a full-screen
    /// view): the user may be typing, so it is never read as empty.
    Unknown,
}

/// Claude Code: the last line that starts with `❯`, right under a rule and
/// with a rule below. Codex: the last line that starts with `›`, with its
/// status line (`  GPT-… · dir · …` or `? for shortcuts`) below. pi: the box
/// between the last two rules (`─`), without a glyph (pi-tui's editor); a
/// glyph elsewhere is transcript. Any other screen is `Unknown`, also a bare
/// glyph (a shell prompt such as starship's `❯`).
pub fn draft(screen: &str) -> Draft {
    let lines: Vec<&str> = screen.lines().collect();
    let Some(input) = input_box(&lines) else {
        return Draft::Unknown;
    };
    if plain(input[0], true).trim_start().starts_with(PROMPTS) {
        prompt_draft(input)
    } else {
        pi_draft(input)
    }
}

/// Only the input box, excluding transcript and footer activity. Opaque
/// drafts cannot be restored, but changes in this region still reveal typing.
pub fn draft_input(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    input_box(&lines).map(|input| {
        // pi's boundary rules may carry an output scroll count. The
        // boundaries identify the input; their contents are not typing.
        let start = usize::from(is_rule(&plain(input[0], true)));
        let end = input.len() - usize::from(is_rule(&plain(input[input.len() - 1], true)));
        input[start..end]
            .iter()
            .map(|line| plain(line, true).trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn input_box<'a, 'b>(lines: &'a [&'b str]) -> Option<&'a [&'b str]> {
    let rule = |i: usize| is_rule(&plain(lines[i], true));
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| rule(i)).collect();
    let prompt = lines
        .iter()
        .rposition(|l| plain(l, true).trim_start().starts_with(PROMPTS));
    if let Some(at) = prompt {
        let glyph = plain(lines[at], true).trim_start().chars().next();
        if glyph == Some('❯') && at > 0 && rule(at - 1) {
            if let Some(bottom) = rules.iter().copied().find(|&r| r > at) {
                return Some(&lines[at..=bottom]);
            }
        }
        if glyph == Some('›') {
            if let Some(bottom) =
                (at + 1..lines.len()).find(|&i| codex_status(&plain(lines[i], true)))
            {
                return Some(&lines[at..bottom]);
            }
        }
    }
    match rules[..] {
        [.., top, bottom] => Some(&lines[top..=bottom]),
        _ => None,
    }
}

// Plain-text hc reads lose the dim styling. Exact known placeholders only:
// current neutral label: live screen in vega-0h4c.52;
// Temporary hc/Codex workaround: herdrdev/herdr-core #64/3ba03e6,
// c72b82d (draft_wait), #187 (ANSI reads), #75/#208 (send-only-if-empty).
// Simplify once upstream ships: vega-0h4c.53.
// rotating hints: https://github.com/openai/codex/blob/rust-v0.100.0/codex-rs/tui/src/chatwidget.rs#L7060-L7069
pub const CODEX_PLACEHOLDERS: &[&str] = &[
    "Ask Codex to do anything",
    "Explain this codebase",
    "Summarize recent commits",
    "Implement {feature}",
    "Find and fix a bug in @filename",
    "Write tests for @filename",
    "Improve documentation in @filename",
    "Run /review on my current changes",
    "Use /skills to list available skills",
];

/// A line of Codex's footer: `  GPT-6.1-Sol medium · vega · Ready` or
/// `  ? for shortcuts` (seen live).
fn codex_status(line: &str) -> bool {
    line.starts_with("  ") && (line.contains(" · ") || line.trim_end().ends_with("for shortcuts"))
}

/// A full-width rule: only `─`, or pi's scroll indicator (`─── ↑ 3 more ─`).
fn is_rule(line: &str) -> bool {
    let l = line.trim();
    l.starts_with("───") && l.ends_with('─')
}

/// The box from its top to its bottom rule. pi's draft is restored only as
/// one line: ctrl+c clears its editor, but twice within 0.5 s quits pi, and
/// a soft wrap cannot be told from a line break.
fn pi_draft(boxed: &[&str]) -> Draft {
    let (top, bottom) = (plain(boxed[0], true), plain(boxed[boxed.len() - 1], true));
    let mut text: Vec<String> = boxed[1..boxed.len() - 1]
        .iter()
        .map(|l| plain(l, false).trim_end().to_string())
        .collect();
    while text.last().is_some_and(|l| l.trim().is_empty()) {
        text.pop();
    }
    while text.first().is_some_and(|l| l.trim().is_empty()) {
        text.remove(0);
    }
    if text.is_empty() {
        return Draft::None;
    }
    let text = text.join("\n");
    if text.contains('\n')
        || text.contains("[paste #")
        || top.contains(" more ")
        || bottom.contains(" more ")
    {
        Draft::Opaque
    } else {
        Draft::Text(text)
    }
}

/// From the prompt line on: the box ends at the next rule (`─`),
/// continuation lines are indented two columns. Dim text is the agent's
/// suggestion, not the user's.
fn prompt_draft(lines: &[&str]) -> Draft {
    let first = plain(lines[0], false);
    let first = first.trim_start();
    let claude = first.starts_with('❯');
    let first = first
        .trim_start_matches(PROMPTS)
        .trim_start_matches([' ', '\u{a0}']);
    // Codex's input ends before its footer. Keep multiline drafts opaque,
    // including when the first prompt line is empty. ANSI reads retain the
    // dim distinction: never discard an undimmed user-written placeholder.
    if !claude {
        let rest_empty = lines[1..].iter().all(|l| plain(l, false).trim().is_empty());
        let placeholder =
            !lines.iter().any(|l| l.contains('\x1b')) && CODEX_PLACEHOLDERS.contains(&first.trim());
        return if rest_empty && (first.trim().is_empty() || placeholder) {
            Draft::None
        } else {
            Draft::Opaque
        };
    }
    let mut text: Vec<String> = vec![first.trim_end().to_string()];
    text.extend(
        lines[1..]
            .iter()
            .map(|l| plain(l, false))
            .take_while(|l| !l.trim_start().starts_with('─'))
            .map(|l| l.strip_prefix("  ").unwrap_or(&l).trim_end().to_string()),
    );
    while text.last().is_some_and(|l| l.trim().is_empty()) {
        text.pop();
    }
    let text = text.join("\n");
    if text.trim().is_empty() {
        Draft::None
    } else if text.contains("[Pasted text #") || text.contains("[Image #") {
        Draft::Opaque
    } else {
        Draft::Text(text)
    }
}

/// The text of an ANSI line; `keep_dim`: also the dim (SGR 2) text.
pub fn plain(line: &str, keep_dim: bool) -> String {
    let mut out = String::new();
    let mut dim = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            if keep_dim || !dim {
                out.push(c);
            }
            continue;
        }
        if chars.next() != Some('[') {
            continue;
        }
        let mut params = String::new();
        let mut last = None;
        for p in chars.by_ref() {
            if ('@'..='~').contains(&p) {
                last = Some(p);
                break;
            }
            params.push(p);
        }
        if last == Some('m') {
            dim = sgr_dim(&params, dim);
        }
    }
    out
}

/// The dim state after an SGR sequence; skips 38/48 colour arguments.
fn sgr_dim(params: &str, mut dim: bool) -> bool {
    let mut it = params.split(';');
    while let Some(p) = it.next() {
        match p {
            "" | "0" | "22" => dim = false,
            "2" => dim = true,
            "38" | "48" | "58" => match it.next() {
                Some("5") => {
                    it.next();
                }
                Some("2") => {
                    it.nth(2);
                }
                _ => {}
            },
            _ => {}
        }
    }
    dim
}
