//! Herdr doesn't hand its theme to plugins, so the pane works it out the way Herdr does: the
//! built-in theme named in config.toml's [theme] table (herdrthemes.rs, copied from Herdr's
//! source), with the colors of its [theme.custom] table on top. Popups then use what Herdr's own
//! overlays use (its keybinds panel: panel_bg behind text, an accent border), and the log colors
//! are the theme's.
//!
//! Read once at startup. [theme.custom.light] and [theme.custom.dark], and auto_switch, are not
//! applied. A theme this build doesn't know leaves the terminal palette's colors.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::*;

/// herdr_config_path is Herdr's config file. The environment's bytes go into the path as they
/// are, as Go's os.Getenv keeps them.
pub fn herdr_config_path() -> std::path::PathBuf {
    let env = |name: &str| std::env::var_os(name).unwrap_or_default();
    let dir = env("XDG_CONFIG_HOME");
    if !dir.is_empty() {
        return os_path(join_clean_bytes(&[dir.as_encoded_bytes(), b"herdr", b"config.toml"]));
    }
    let home = env("HOME");
    os_path(join_clean_bytes(&[home.as_encoded_bytes(), b".config", b"herdr", b"config.toml"]))
}

/// os_path is a path made of raw bytes.
pub(crate) fn os_path(bytes: Vec<u8>) -> std::path::PathBuf {
    std::path::PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes))
}

/// join_clean_bytes is join_clean over bytes that need not be UTF-8: filepath.Join works on a
/// Go string's bytes. Each byte goes through join_clean as the char of the same value, which
/// only looks at '/' and '.', and comes back as that byte.
pub(crate) fn join_clean_bytes(elems: &[&[u8]]) -> Vec<u8> {
    let latin: Vec<String> = elems.iter().map(|e| e.iter().copied().map(char::from).collect()).collect();
    let refs: Vec<&str> = latin.iter().map(String::as_str).collect();
    join_clean(&refs).chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect()
}

/// join_clean is filepath.Join: the non-empty elements joined with "/", then cleaned lexically
/// (filepath.Clean).
pub(crate) fn join_clean(elems: &[&str]) -> String {
    let parts: Vec<&str> = elems.iter().copied().filter(|e| !e.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    clean_path(&parts.join("/"))
}

/// clean_path is filepath.Clean on Unix: "." and ".." elements and repeated slashes resolved
/// lexically, "." for nothing.
fn clean_path(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let rooted = path.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|last| *last != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            part => out.push(part),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_string(),
        (false, false) => joined,
    }
}

/// MAX_SCAN_TOKEN is bufio.MaxScanTokenSize: a longer line stops a bufio.Scanner.
const MAX_SCAN_TOKEN: usize = 64 * 1024;

/// read_herdr_theme returns a Herdr config's theme name and its [theme.custom] colors (token ->
/// color text). It reads the simple `key = "value"` lines those tables hold and skips the rest.
pub fn read_herdr_theme(config: &str) -> (String, HashMap<String, String>) {
    let mut name = String::new();
    let mut custom: HashMap<String, String> = HashMap::new();
    let mut table = String::new();
    for line in scan_lines(config) {
        let line = line.trim();
        if line.starts_with('[') {
            let head = line.split('#').next().unwrap_or("");
            table = head.trim_matches(|c| "[] \t".contains(c)).trim().to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if line.starts_with('#') || (table != "theme" && table != "theme.custom") {
            continue;
        }
        let (key, value) = (key.trim(), value.trim());
        let quote = value.as_bytes().first().copied().unwrap_or(0);
        if value.len() < 2 || (quote != b'"' && quote != b'\'') {
            continue;
        }
        // The quote is one byte, so the text after it starts on a character boundary, and the
        // closing quote found in it is one too.
        let inner = value.get(1..).unwrap_or("");
        let Some(end) = inner.bytes().position(|b| b == quote) else { continue };
        let text = inner.get(..end).unwrap_or("");
        if table == "theme.custom" {
            custom.insert(key.to_string(), text.to_string());
        } else if key == "name" {
            name = text.to_string();
        }
    }
    (name, custom)
}

/// scan_lines is what a bufio.Scanner reads from text: its lines without the line break (or a
/// \r before it), up to a line too long for the scanner, which ends the scan.
fn scan_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (line, next) = match rest.split_once('\n') {
            Some((line, next)) => (line, next),
            None => (rest, ""),
        };
        if line.len() >= MAX_SCAN_TOKEN {
            break;
        }
        lines.push(line.strip_suffix('\r').unwrap_or(line));
        rest = next;
    }
    lines
}

/// HERDR_THEME_ALIASES are the other names Herdr accepts for a built-in theme
/// (canonical_theme_name in its src/config/theme.rs).
pub static HERDR_THEME_ALIASES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ("catppuccin-mocha", "catppuccin"),
        ("latte", "catppuccin-latte"),
        ("light", "catppuccin-latte"),
        ("tokyonight", "tokyo-night"),
        ("tokyo-day", "tokyo-night-day"),
        ("tokyonight-day", "tokyo-night-day"),
        ("gruvbox-dark", "gruvbox"),
        ("onedark", "one-dark"),
        ("onelight", "one-light"),
        ("solarized-dark", "solarized"),
        ("lotus", "kanagawa-lotus"),
        ("rosepine", "rose-pine"),
        ("rosepine-dawn", "rose-pine-dawn"),
        ("dawn", "rose-pine-dawn"),
    ])
});

/// resolve_herdr_theme is the palette Herdr draws with for a config's theme name and custom
/// colors: the built-in theme (catppuccin when none is named) with the custom colors on top. An
/// unknown name, or "terminal", gives the custom colors alone.
pub fn resolve_herdr_theme(name: &str, custom: &HashMap<String, String>) -> HashMap<String, String> {
    let mut name = cw_go_lower(name.trim()).replace([' ', '_'], "-");
    if name.is_empty() {
        name = "catppuccin".to_string();
    }
    if let Some(canonical) = HERDR_THEME_ALIASES.get(name.as_str()) {
        name = canonical.to_string();
    }
    let mut theme: HashMap<String, String> = HashMap::new();
    if let Some(builtin) = HERDR_BUILTIN_THEMES.get(name.as_str()) {
        for (token, color) in builtin {
            theme.insert(token.to_string(), color.to_string());
        }
    }
    for (token, color) in custom {
        theme.insert(token.clone(), color.clone());
    }
    theme
}

/// NAMED_COLORS are the color names Herdr accepts, as SGR foreground codes.
pub static NAMED_COLORS: LazyLock<HashMap<&'static str, i64>> = LazyLock::new(|| {
    HashMap::from([
        ("black", 30),
        ("red", 31),
        ("green", 32),
        ("yellow", 33),
        ("blue", 34),
        ("magenta", 35),
        ("cyan", 36),
        ("gray", 37),
        ("grey", 37),
        ("darkgray", 90),
        ("darkgrey", 90),
        ("lightred", 91),
        ("lightgreen", 92),
        ("lightyellow", 93),
        ("lightblue", 94),
        ("lightmagenta", 95),
        ("lightcyan", 96),
        ("white", 97),
    ])
});

/// color_params turns a Herdr color (hex, rgb(r,g,b) or a name) into SGR parameters for the
/// foreground, or the background when bg. None for the reset aliases and for text that isn't a
/// color, which leave the terminal's own color.
pub fn color_params(text: &str, bg: bool) -> Option<String> {
    let s = cw_go_lower(text.trim());
    let rgb = |r: i64, g: i64, b: i64| -> Option<String> {
        let lead = if bg { 48 } else { 38 };
        Some(format!("{lead};2;{r};{g};{b}"))
    };
    if s.starts_with('#') && s.len() == 7 {
        if let Some(v) = parse_hex(s.get(1..).unwrap_or("")) {
            return rgb(v >> 16, (v >> 8) & 0xff, v & 0xff);
        }
    } else if s.starts_with('#') && s.len() == 4 {
        if let Some(v) = parse_hex(s.get(1..).unwrap_or("")) {
            return rgb((v >> 8) * 17, ((v >> 4) & 0xf) * 17, (v & 0xf) * 17);
        }
    } else if let Some(inner) = s.strip_prefix("rgb(").and_then(|rest| rest.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() == 3 {
            let mut n = [0i64; 3];
            for (slot, part) in n.iter_mut().zip(&parts) {
                match part.trim().parse::<i64>() {
                    Ok(v) if (0..=255).contains(&v) => *slot = v,
                    _ => return None,
                }
            }
            return rgb(n[0], n[1], n[2]);
        }
    } else if let Some(&code) = NAMED_COLORS.get(s.as_str()) {
        let code = if bg { code + 10 } else { code };
        return Some(code.to_string());
    }
    None
}

/// parse_hex is strconv.ParseUint(s, 16, _) for the few hex digits a color has: digits only, no
/// sign or prefix.
fn parse_hex(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    i64::from_str_radix(s, 16).ok()
}

/// HERDR_THEME is the palette Herdr is drawing with, read once. Empty when its config can't be
/// read: the panes then keep the terminal palette's colors.
pub static HERDR_THEME: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let Ok(data) = std::fs::read(herdr_config_path()) else { return HashMap::new() };
    let (name, custom) = read_herdr_theme(&String::from_utf8_lossy(&data));
    resolve_herdr_theme(&name, &custom)
});

/// theme_token is a theme's color text for a token, "" where it has none (Go's `theme[token]`).
fn theme_token<'a>(theme: &'a HashMap<String, String>, name: &str) -> &'a str {
    theme.get(name).map_or("", String::as_str)
}

/// theme_fg is the SGR parameters for a theme token as a foreground, or the terminal palette's
/// code given as fallback where the theme has no color for it.
pub fn theme_fg(theme: &HashMap<String, String>, token: &str, fallback: &str) -> String {
    color_params(theme_token(theme, token), false).unwrap_or_else(|| fallback.to_string())
}

/// theme_panel is the style a popup is filled with, as Herdr fills its own: the theme's text on
/// its panel_bg. With no theme it is none, and the popup draws on the pane's default colors; a
/// panel_bg set to a reset alias leaves the background alone, as it does in Herdr.
pub fn theme_panel(theme: &HashMap<String, String>) -> String {
    let mut params: Vec<String> = Vec::new();
    if let Some(text) = color_params(theme_token(theme, "text"), false) {
        params.push(text);
    }
    if let Some(bg) = color_params(theme_token(theme, "panel_bg"), true) {
        params.push(bg);
    }
    if params.is_empty() {
        return String::new();
    }
    format!("\x1b[{}m", params.join(";"))
}

/// theme_style is a theme token as a foreground (or a background when bg), or fallback where the
/// theme has no color for it.
pub fn theme_style(theme: &HashMap<String, String>, token: &str, bg: bool, fallback: &str) -> String {
    match color_params(theme_token(theme, token), bg) {
        Some(params) => format!("\x1b[{params}m"),
        None => fallback.to_string(),
    }
}

/// theme_accent is the style of a popup's border, the theme's accent as Herdr uses it, or none.
pub fn theme_accent(theme: &HashMap<String, String>) -> String {
    match color_params(theme_token(theme, "accent"), false) {
        Some(params) => format!("\x1b[{params}m"),
        None => String::new(),
    }
}

/// theme_button is the style of a popup's close button, as Herdr draws its " esc close ": bold,
/// the panel's color on the accent. With no theme it is bold and reversed.
pub fn theme_button(theme: &HashMap<String, String>) -> String {
    match (
        color_params(theme_token(theme, "panel_bg"), false),
        color_params(theme_token(theme, "accent"), true),
    ) {
        (Some(fg), Some(bg)) => format!("\x1b[1;{fg};{bg}m"),
        _ => "\x1b[1;7m".to_string(),
    }
}

// The expected values below were printed by the Go plugin (herdrtheme.go, filepath.Join) for the
// same inputs, so these tests pin the port to Go's behavior.
#[cfg(test)]
#[allow(clippy::type_complexity)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn sorted(m: &HashMap<String, String>) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = m.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        pairs.sort();
        pairs
    }

    fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    /// expand writes out the {x70000} markers of a long test text: the letter that many times.
    fn expand(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let close = after.find('}').unwrap();
            let marker = &after[..close];
            let letter = &marker[..1];
            let n: usize = marker[1..].parse().unwrap();
            out.push_str(&letter.repeat(n));
            rest = &after[close + 1..];
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn read_herdr_theme_matches_go() {
        for &(config, name, custom) in CONFIGS {
            let (got_name, got_custom) = read_herdr_theme(&expand(config));
            assert_eq!(got_name, name, "name in {config:?}");
            assert_eq!(sorted(&got_custom), owned(custom), "custom colors in {config:?}");
        }
    }

    #[test]
    fn resolve_herdr_theme_matches_go() {
        for &(name, custom, want) in RESOLVED {
            assert_eq!(
                sorted(&resolve_herdr_theme(name, &map(custom))),
                owned(want),
                "theme {name:?} {custom:?}"
            );
        }
    }

    #[test]
    fn theme_styles_match_go() {
        for &(name, custom, want) in THEME_STYLES {
            let theme = resolve_herdr_theme(name, &map(custom));
            let got = [
                theme_panel(&theme),
                theme_accent(&theme),
                theme_button(&theme),
                theme_fg(&theme, "red", "31"),
                theme_fg(&theme, "blue", "34"),
                theme_style(&theme, "subtext0", false, ""),
                theme_style(&theme, "selection_bg", true, SGR_REV),
                theme_style(&theme, "active_row_bg", true, &format!("{SGR_DIM}{SGR_REV}")),
                theme_style(&theme, "overlay1", false, SGR_DIM),
            ];
            assert_eq!(got, want.map(String::from), "styles of {name:?} {custom:?}");
        }
    }

    #[test]
    fn color_params_match_go() {
        for &(text, bg, want) in COLOR_PARAMS {
            assert_eq!(color_params(text, bg), want.map(String::from), "color_params({text:?}, {bg})");
        }
    }

    // strings.ToLower maps each rune on its own: U+0130 is "i", not "i\u{307}" (Go 1.27).
    #[test]
    fn names_lowercase_per_rune_as_go() {
        assert_eq!(color_params("WH\u{130}TE", false), Some("97".to_string()));
        let latte = resolve_herdr_theme("catppuccin-latte", &HashMap::new());
        assert_eq!(latte.len(), 18);
        assert_eq!(resolve_herdr_theme("L\u{130}ght", &HashMap::new()), latte);
    }

    #[test]
    fn config_path_joins_like_go() {
        for &(elems, want) in JOINS {
            assert_eq!(join_clean(elems), want, "filepath.Join({elems:?})");
        }
        assert!(herdr_config_path().ends_with("herdr/config.toml"));
        assert_eq!(
            join_clean_bytes(&[b"/Users/a\xffb/", b"../a\xffb//.config", b"herdr"]),
            b"/Users/a\xffb/.config/herdr"
        );
    }

    /// Go's os.Getenv keeps an environment value that is not UTF-8, so $HOME's bytes reach the
    /// socket and config paths as they are. Go printed "/Users/a\xffb/.jaca/jacad.sock" and
    /// "/Users/a\xffb/.config/herdr/config.toml". The paths are read in a child copy of this test
    /// binary that has that environment.
    #[test]
    fn a_non_utf8_home_reaches_the_paths() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        const CHILD: &str = "JACA_NON_UTF8_HOME_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(socket_path().as_os_str().as_bytes(), b"/Users/a\xffb/.jaca/jacad.sock");
            assert_eq!(
                herdr_config_path().as_os_str().as_bytes(),
                b"/Users/a\xffb/.config/herdr/config.toml"
            );
            std::process::exit(0);
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "herdrtheme::tests::a_non_utf8_home_reaches_the_paths", "--test-threads=1"])
            .env(CHILD, "1")
            .env("HOME", std::ffi::OsString::from_vec(b"/Users/a\xffb".to_vec()))
            .env("XDG_CONFIG_HOME", "")
            .env("JACA_DAEMON_DIR", "")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    }

    #[rustfmt::skip]
    const CONFIGS: &[(&str, &str, &[(&str, &str)])] = &[
        ("", "", &[]),
        ("[theme]\u{a}name = \"TokyoNight\"   # an alias, any case\u{a}\u{a}[theme.custom]\u{a}red = \"#ff0000\"  # with a comment\u{a}green = 'lightgreen'\u{a}yellow = \"reset\"\u{a}blue = not-a-string\u{a}\u{a}[theme.custom.dark]\u{a}red = \"#000000\"\u{a}\u{a}[ui]\u{a}name = \"not the theme\"\u{a}", "TokyoNight", &[("green", "lightgreen"), ("red", "#ff0000"), ("yellow", "reset")]),
        ("name = \"top level\"\u{a}[ theme ] # comment\u{a}name='dracula'\u{a}", "dracula", &[]),
        ("[theme]\u{d}\u{a}name = \"nord\"\u{d}\u{a}[theme.custom]\u{d}\u{a}accent = \"#123\"\u{d}\u{a}", "nord", &[("accent", "#123")]),
        ("[theme]\u{a}# name = \"commented\"\u{a}name = \"a=b\"\u{a}", "a=b", &[]),
        ("[theme]\u{a}name = \"unterminated\u{a}[theme.custom]\u{a}x = \"\"\u{a}y = \"a\"b\"\u{a}z=\"q\"\u{a}", "", &[("x", ""), ("y", "a"), ("z", "q")]),
        ("[theme]\u{a}name = x\u{a}name = \"\"\u{a}", "", &[]),
        ("[theme.custom]\u{a}  text = \"#ffffff\"  \u{a}\u{9}panel_bg = \"rgb(1, 2, 3)\"\u{a}=\"nokey\"\u{a}", "", &[("", "nokey"), ("panel_bg", "rgb(1, 2, 3)"), ("text", "#ffffff")]),
        ("[theme]\u{a}name = \"one\"\u{a}name = \"two\"\u{a}[other]\u{a}[theme]\u{a}", "two", &[]),
        ("[[theme]]\u{a}name = \"arrays\"\u{a}", "arrays", &[]),
        ("[theme] # x\u{a}name = \"rose pine\"\u{a}[theme.custom] # y\u{a}red = \"#abcdef\" # z\u{a}", "rose pine", &[("red", "#abcdef")]),
        ("[theme]\u{a}name = \"{x70000}\"\u{a}[theme.custom]\u{a}red = \"blue\"\u{a}", "", &[]),
        ("[theme]\u{a}name = \"ok\"\u{a}{y65535}\u{a}[theme.custom]\u{a}red = \"blue\"\u{a}", "ok", &[("red", "blue")]),
        ("[theme]\u{a}name = \"ok\"\u{a}{y65536}\u{a}[theme.custom]\u{a}red = \"blue\"\u{a}", "ok", &[]),
        ("[theme.custom]\u{a}red = \"blue\"\u{a}{z65536}", "", &[("red", "blue")]),
        ("[theme.custom]\u{a}red = \"blue\"\u{a}{z65535}", "", &[("red", "blue")]),
        ("[theme]\u{a}name = \"last line\"", "last line", &[]),
        ("[theme]\u{a}name = \"\u{65e5}\u{672c}\"\u{a}[theme.custom]\u{a}\u{30ad}\u{30fc} = \"\u{5024}\"\u{a}", "\u{65e5}\u{672c}", &[("\u{30ad}\u{30fc}", "\u{5024}")]),
    ];

    #[rustfmt::skip]
    const RESOLVED: &[(&str, &[(&str, &str)], &[(&str, &str)])] = &[
        ("", &[], &[("accent", "#89b4fa"), ("active_row_bg", "#1e1e2e"), ("blue", "#89b4fa"), ("green", "#a6e3a1"), ("mauve", "#cba6f7"), ("overlay0", "#6c7086"), ("overlay1", "#7f849c"), ("panel_bg", "#181825"), ("peach", "#fab387"), ("red", "#f38ba8"), ("selection_bg", "#313244"), ("subtext0", "#a6adc8"), ("surface0", "#313244"), ("surface1", "#45475a"), ("surface_dim", "#1e1e2e"), ("teal", "#94e2d5"), ("text", "#cdd6f4"), ("yellow", "#f9e2af")]),
        ("  Tokyo_Night ", &[], &[("accent", "#7aa2f7"), ("active_row_bg", "#232636"), ("blue", "#7aa2f7"), ("green", "#9ece6a"), ("mauve", "#bb9af7"), ("overlay0", "#565f89"), ("overlay1", "#697196"), ("panel_bg", "#1a1b26"), ("peach", "#ff9e64"), ("red", "#f7768e"), ("selection_bg", "#2d3650"), ("subtext0", "#a9b1d6"), ("surface0", "#24283b"), ("surface1", "#414868"), ("surface_dim", "#1a1b26"), ("teal", "#7dcfff"), ("text", "#c0caf5"), ("yellow", "#e0af68")]),
        ("LATTE", &[], &[("accent", "#1e66f5"), ("active_row_bg", "#e6e9ef"), ("blue", "#1e66f5"), ("green", "#40a02b"), ("mauve", "#8839ef"), ("overlay0", "#9ca0b0"), ("overlay1", "#8c8fa1"), ("panel_bg", "#eff1f5"), ("peach", "#fe640b"), ("red", "#d20f39"), ("selection_bg", "#bdd0f5"), ("subtext0", "#6c6f85"), ("surface0", "#ccd0da"), ("surface1", "#bcc0cc"), ("surface_dim", "#e6e9ef"), ("teal", "#179299"), ("text", "#4c4f69"), ("yellow", "#df8e1d")]),
        ("terminal", &[], &[]),
        ("unknown", &[("red", "#ff0000")], &[("red", "#ff0000")]),
        ("rose pine", &[], &[("accent", "#c4a7e7"), ("active_row_bg", "#26233a"), ("blue", "#31748f"), ("green", "#31748f"), ("mauve", "#c4a7e7"), ("overlay0", "#6e6a86"), ("overlay1", "#908caa"), ("panel_bg", "#191724"), ("peach", "#ea9a97"), ("red", "#eb6f92"), ("selection_bg", "#3b344b"), ("subtext0", "#c8c5dc"), ("surface0", "#1f1d2e"), ("surface1", "#26233a"), ("surface_dim", "#26233a"), ("teal", "#9ccfd8"), ("text", "#e0def4"), ("yellow", "#f6c177")]),
        ("dawn", &[], &[("accent", "#907aa9"), ("active_row_bg", "#e3d9cf"), ("blue", "#286983"), ("green", "#286983"), ("mauve", "#907aa9"), ("overlay0", "#9893a5"), ("overlay1", "#797593"), ("panel_bg", "#faf4ed"), ("peach", "#d7827e"), ("red", "#b4637a"), ("selection_bg", "#f2e9e1"), ("subtext0", "#797593"), ("surface0", "#f2e9e1"), ("surface1", "#fffaf3"), ("surface_dim", "#f2e9e1"), ("teal", "#56949f"), ("text", "#464261"), ("yellow", "#ea9d34")]),
        ("catppuccin-mocha", &[("accent", "reset"), ("text", "white")], &[("accent", "reset"), ("active_row_bg", "#1e1e2e"), ("blue", "#89b4fa"), ("green", "#a6e3a1"), ("mauve", "#cba6f7"), ("overlay0", "#6c7086"), ("overlay1", "#7f849c"), ("panel_bg", "#181825"), ("peach", "#fab387"), ("red", "#f38ba8"), ("selection_bg", "#313244"), ("subtext0", "#a6adc8"), ("surface0", "#313244"), ("surface1", "#45475a"), ("surface_dim", "#1e1e2e"), ("teal", "#94e2d5"), ("text", "white"), ("yellow", "#f9e2af")]),
        ("Gruvbox Dark", &[], &[("accent", "#d79921"), ("active_row_bg", "#323130"), ("blue", "#83a598"), ("green", "#b8bb26"), ("mauve", "#d3869b"), ("overlay0", "#928374"), ("overlay1", "#a89984"), ("panel_bg", "#282828"), ("peach", "#fe8019"), ("red", "#fb4934"), ("selection_bg", "#4b3f27"), ("subtext0", "#d5c4a1"), ("surface0", "#3c3836"), ("surface1", "#504945"), ("surface_dim", "#282828"), ("teal", "#8ec07c"), ("text", "#ebdbb2"), ("yellow", "#fabd2f")]),
        ("solarized-dark", &[], &[("accent", "#268bd2"), ("active_row_bg", "#164b57"), ("blue", "#268bd2"), ("green", "#859900"), ("mauve", "#d33682"), ("overlay0", "#586e75"), ("overlay1", "#657b83"), ("panel_bg", "#002b36"), ("peach", "#cb4b16"), ("red", "#dc322f"), ("selection_bg", "#083e55"), ("subtext0", "#839496"), ("surface0", "#073642"), ("surface1", "#586e75"), ("surface_dim", "#002b36"), ("teal", "#2aa198"), ("text", "#93a1a1"), ("yellow", "#b58900")]),
        ("lotus", &[], &[("accent", "#4d699b"), ("active_row_bg", "#d5cea3"), ("blue", "#4d699b"), ("green", "#6f894e"), ("mauve", "#624c83"), ("overlay0", "#a09cac"), ("overlay1", "#8a8980"), ("panel_bg", "#f2ecbc"), ("peach", "#cc6d00"), ("red", "#c84053"), ("selection_bg", "#dcd5ac"), ("subtext0", "#43436c"), ("surface0", "#dcd5ac"), ("surface1", "#c9cbd1"), ("surface_dim", "#d5cea3"), ("teal", "#4e8ca2"), ("text", "#545464"), ("yellow", "#77713f")]),
        ("vesper", &[("panel_bg", "#abc")], &[("accent", "#ffc799"), ("active_row_bg", "#101010"), ("blue", "#b0b0b0"), ("green", "#99ffe4"), ("mauve", "#ffd1a8"), ("overlay0", "#5c5c5c"), ("overlay1", "#7e7e7e"), ("panel_bg", "#abc"), ("peach", "#ffc799"), ("red", "#ff8080"), ("selection_bg", "#232323"), ("subtext0", "#a0a0a0"), ("surface0", "#232323"), ("surface1", "#282828"), ("surface_dim", "#101010"), ("teal", "#66ddcc"), ("text", "#ffffff"), ("yellow", "#ffc799")]),
        ("terminal", &[("accent", "blue"), ("panel_bg", "black"), ("text", "rgb(10,20,30)")], &[("accent", "blue"), ("panel_bg", "black"), ("text", "rgb(10,20,30)")]),
        ("terminal", &[("panel_bg", "reset"), ("text", "#ffffff")], &[("panel_bg", "reset"), ("text", "#ffffff")]),
        ("terminal", &[("panel_bg", "#000000")], &[("panel_bg", "#000000")]),
    ];

    #[rustfmt::skip]
    const THEME_STYLES: &[(&str, &[(&str, &str)], [&str; 9])] = &[
        ("", &[], ["\u{1b}[38;2;205;214;244;48;2;24;24;37m", "\u{1b}[38;2;137;180;250m", "\u{1b}[1;38;2;24;24;37;48;2;137;180;250m", "38;2;243;139;168", "38;2;137;180;250", "\u{1b}[38;2;166;173;200m", "\u{1b}[48;2;49;50;68m", "\u{1b}[48;2;30;30;46m", "\u{1b}[38;2;127;132;156m"]),
        ("  Tokyo_Night ", &[], ["\u{1b}[38;2;192;202;245;48;2;26;27;38m", "\u{1b}[38;2;122;162;247m", "\u{1b}[1;38;2;26;27;38;48;2;122;162;247m", "38;2;247;118;142", "38;2;122;162;247", "\u{1b}[38;2;169;177;214m", "\u{1b}[48;2;45;54;80m", "\u{1b}[48;2;35;38;54m", "\u{1b}[38;2;105;113;150m"]),
        ("LATTE", &[], ["\u{1b}[38;2;76;79;105;48;2;239;241;245m", "\u{1b}[38;2;30;102;245m", "\u{1b}[1;38;2;239;241;245;48;2;30;102;245m", "38;2;210;15;57", "38;2;30;102;245", "\u{1b}[38;2;108;111;133m", "\u{1b}[48;2;189;208;245m", "\u{1b}[48;2;230;233;239m", "\u{1b}[38;2;140;143;161m"]),
        ("terminal", &[], ["", "", "\u{1b}[1;7m", "31", "34", "", "\u{1b}[7m", "\u{1b}[2m\u{1b}[7m", "\u{1b}[2m"]),
        ("unknown", &[("red", "#ff0000")], ["", "", "\u{1b}[1;7m", "38;2;255;0;0", "34", "", "\u{1b}[7m", "\u{1b}[2m\u{1b}[7m", "\u{1b}[2m"]),
        ("rose pine", &[], ["\u{1b}[38;2;224;222;244;48;2;25;23;36m", "\u{1b}[38;2;196;167;231m", "\u{1b}[1;38;2;25;23;36;48;2;196;167;231m", "38;2;235;111;146", "38;2;49;116;143", "\u{1b}[38;2;200;197;220m", "\u{1b}[48;2;59;52;75m", "\u{1b}[48;2;38;35;58m", "\u{1b}[38;2;144;140;170m"]),
        ("dawn", &[], ["\u{1b}[38;2;70;66;97;48;2;250;244;237m", "\u{1b}[38;2;144;122;169m", "\u{1b}[1;38;2;250;244;237;48;2;144;122;169m", "38;2;180;99;122", "38;2;40;105;131", "\u{1b}[38;2;121;117;147m", "\u{1b}[48;2;242;233;225m", "\u{1b}[48;2;227;217;207m", "\u{1b}[38;2;121;117;147m"]),
        ("catppuccin-mocha", &[("accent", "reset"), ("text", "white")], ["\u{1b}[97;48;2;24;24;37m", "", "\u{1b}[1;7m", "38;2;243;139;168", "38;2;137;180;250", "\u{1b}[38;2;166;173;200m", "\u{1b}[48;2;49;50;68m", "\u{1b}[48;2;30;30;46m", "\u{1b}[38;2;127;132;156m"]),
        ("Gruvbox Dark", &[], ["\u{1b}[38;2;235;219;178;48;2;40;40;40m", "\u{1b}[38;2;215;153;33m", "\u{1b}[1;38;2;40;40;40;48;2;215;153;33m", "38;2;251;73;52", "38;2;131;165;152", "\u{1b}[38;2;213;196;161m", "\u{1b}[48;2;75;63;39m", "\u{1b}[48;2;50;49;48m", "\u{1b}[38;2;168;153;132m"]),
        ("solarized-dark", &[], ["\u{1b}[38;2;147;161;161;48;2;0;43;54m", "\u{1b}[38;2;38;139;210m", "\u{1b}[1;38;2;0;43;54;48;2;38;139;210m", "38;2;220;50;47", "38;2;38;139;210", "\u{1b}[38;2;131;148;150m", "\u{1b}[48;2;8;62;85m", "\u{1b}[48;2;22;75;87m", "\u{1b}[38;2;101;123;131m"]),
        ("lotus", &[], ["\u{1b}[38;2;84;84;100;48;2;242;236;188m", "\u{1b}[38;2;77;105;155m", "\u{1b}[1;38;2;242;236;188;48;2;77;105;155m", "38;2;200;64;83", "38;2;77;105;155", "\u{1b}[38;2;67;67;108m", "\u{1b}[48;2;220;213;172m", "\u{1b}[48;2;213;206;163m", "\u{1b}[38;2;138;137;128m"]),
        ("vesper", &[("panel_bg", "#abc")], ["\u{1b}[38;2;255;255;255;48;2;170;187;204m", "\u{1b}[38;2;255;199;153m", "\u{1b}[1;38;2;170;187;204;48;2;255;199;153m", "38;2;255;128;128", "38;2;176;176;176", "\u{1b}[38;2;160;160;160m", "\u{1b}[48;2;35;35;35m", "\u{1b}[48;2;16;16;16m", "\u{1b}[38;2;126;126;126m"]),
        ("terminal", &[("accent", "blue"), ("panel_bg", "black"), ("text", "rgb(10,20,30)")], ["\u{1b}[38;2;10;20;30;40m", "\u{1b}[34m", "\u{1b}[1;30;44m", "31", "34", "", "\u{1b}[7m", "\u{1b}[2m\u{1b}[7m", "\u{1b}[2m"]),
        ("terminal", &[("panel_bg", "reset"), ("text", "#ffffff")], ["\u{1b}[38;2;255;255;255m", "", "\u{1b}[1;7m", "31", "34", "", "\u{1b}[7m", "\u{1b}[2m\u{1b}[7m", "\u{1b}[2m"]),
        ("terminal", &[("panel_bg", "#000000")], ["\u{1b}[48;2;0;0;0m", "", "\u{1b}[1;7m", "31", "34", "", "\u{1b}[7m", "\u{1b}[2m\u{1b}[7m", "\u{1b}[2m"]),
    ];

    #[rustfmt::skip]
    const COLOR_PARAMS: &[(&str, bool, Option<&str>)] = &[
        ("", false, None),
        ("", true, None),
        ("#ff0000", false, Some("38;2;255;0;0")),
        ("#ff0000", true, Some("48;2;255;0;0")),
        ("#FF0000", false, Some("38;2;255;0;0")),
        ("#FF0000", true, Some("48;2;255;0;0")),
        (" #abcdef ", false, Some("38;2;171;205;239")),
        (" #abcdef ", true, Some("48;2;171;205;239")),
        ("#abc", false, Some("38;2;170;187;204")),
        ("#abc", true, Some("48;2;170;187;204")),
        ("#ABC", false, Some("38;2;170;187;204")),
        ("#ABC", true, Some("48;2;170;187;204")),
        ("#12345", false, None),
        ("#12345", true, None),
        ("#1234567", false, None),
        ("#1234567", true, None),
        ("#ggg", false, None),
        ("#ggg", true, None),
        ("#+12345", false, None),
        ("#+12345", true, None),
        ("#-12345", false, None),
        ("#-12345", true, None),
        ("#+ab", false, None),
        ("#+ab", true, None),
        ("#0x1", false, None),
        ("#0x1", true, None),
        ("rgb(1,2,3)", false, Some("38;2;1;2;3")),
        ("rgb(1,2,3)", true, Some("48;2;1;2;3")),
        ("rgb( 1 , 2 , 3 )", false, Some("38;2;1;2;3")),
        ("rgb( 1 , 2 , 3 )", true, Some("48;2;1;2;3")),
        ("RGB(255,255,255)", false, Some("38;2;255;255;255")),
        ("RGB(255,255,255)", true, Some("48;2;255;255;255")),
        ("rgb(1,2)", false, None),
        ("rgb(1,2)", true, None),
        ("rgb(1,2,300)", false, None),
        ("rgb(1,2,300)", true, None),
        ("rgb(-1,2,3)", false, None),
        ("rgb(-1,2,3)", true, None),
        ("rgb(+1,2,3)", false, Some("38;2;1;2;3")),
        ("rgb(+1,2,3)", true, Some("48;2;1;2;3")),
        ("rgb(1,2,3,4)", false, None),
        ("rgb(1,2,3,4)", true, None),
        ("rgb()", false, None),
        ("rgb()", true, None),
        ("rgb(1,2,)", false, None),
        ("rgb(1,2,)", true, None),
        ("rgb(1, 2, 3", false, None),
        ("rgb(1, 2, 3", true, None),
        ("transparent", false, None),
        ("transparent", true, None),
        ("reset", false, None),
        ("reset", true, None),
        ("default", false, None),
        ("default", true, None),
        ("chartreuse", false, None),
        ("chartreuse", true, None),
        ("red", false, Some("31")),
        ("red", true, Some("41")),
        ("Red", false, Some("31")),
        ("Red", true, Some("41")),
        (" grey ", false, Some("37")),
        (" grey ", true, Some("47")),
        ("darkgrey", false, Some("90")),
        ("darkgrey", true, Some("100")),
        ("lightmagenta", false, Some("95")),
        ("lightmagenta", true, Some("105")),
        ("white", false, Some("97")),
        ("white", true, Some("107")),
        ("black", false, Some("30")),
        ("black", true, Some("40")),
        ("#ffffff", false, Some("38;2;255;255;255")),
        ("#ffffff", true, Some("48;2;255;255;255")),
        ("#000", false, Some("38;2;0;0;0")),
        ("#000", true, Some("48;2;0;0;0")),
        ("#a_bcde", false, None),
        ("#a_bcde", true, None),
        ("rgb(1_0,2,3)", false, None),
        ("rgb(1_0,2,3)", true, None),
        ("#\u{e9}\u{e9}", false, None),
        ("#\u{e9}\u{e9}", true, None),
        ("rgb(01,002,0003)", false, Some("38;2;1;2;3")),
        ("rgb(01,002,0003)", true, Some("48;2;1;2;3")),
        ("rgb(256,0,0)", false, None),
        ("rgb(256,0,0)", true, None),
    ];

    #[rustfmt::skip]
    const JOINS: &[(&[&str], &str)] = &[
        (&["/home/u", ".config", "herdr", "config.toml"], "/home/u/.config/herdr/config.toml"),
        (&["/x/", "herdr", "config.toml"], "/x/herdr/config.toml"),
        (&["/a/../b", "herdr", "config.toml"], "/b/herdr/config.toml"),
        (&["", ".config", "herdr", "config.toml"], ".config/herdr/config.toml"),
        (&["rel//dir/./", "herdr", "config.toml"], "rel/dir/herdr/config.toml"),
        (&["../up", "herdr", "config.toml"], "../up/herdr/config.toml"),
        (&["/", "herdr", "config.toml"], "/herdr/config.toml"),
        (&["/../..", "herdr", "config.toml"], "/herdr/config.toml"),
        (&["a/b/../../..", "herdr", "config.toml"], "../herdr/config.toml"),
        (&["", "", ""], ""),
        (&[".", "."], "."),
        (&["a", "..", ".."], ".."),
        (&["//double//slash", "x"], "/double/slash/x"),
    ];
}
