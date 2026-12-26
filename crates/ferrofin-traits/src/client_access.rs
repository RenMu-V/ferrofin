//! Shared client detection for access checks and playback statistics.

use ferrofin_model::client_access::{
    ClientAccessMode, ClientAccessRule, ClientAccessSettings, ClientPlatform, ClientRuleKind,
};

use crate::web_access::is_web_client;

/// Message returned when the server-wide policy denies a client.
pub const CLIENT_ACCESS_DENIED: &str = "当前客户端访问受限，请使用服务器允许的客户端";

/// Normalized client identity and the bounded inputs used to classify it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientProfile {
    /// Type of device used by the app.
    pub platform: ClientPlatform,
    /// Canonical app name, or the reported name of an unrecognized app.
    pub app: String,
    /// Original client label.
    pub raw_client: String,
    /// Original device label.
    pub device: String,
    /// HTTP user agent.
    pub user_agent: String,
}

impl Default for ClientProfile {
    fn default() -> Self {
        classify_client("", "", "")
    }
}

fn starts_with_alias(value: &str, alias: &str) -> bool {
    let Some(prefix) = value.get(..alias.len()) else {
        return false;
    };
    prefix.eq_ignore_ascii_case(alias)
        && value.get(alias.len()..).is_some_and(|suffix| {
            suffix.is_empty() || suffix.starts_with([' ', '-', '_', '/', '(', '.'])
        })
}

fn bounded(value: &str) -> String {
    value.trim().chars().take(160).collect()
}

const KNOWN_APPS: &[(&str, &str, ClientPlatform)] = &[
    (
        "jellyfin android tv",
        "Jellyfin Android TV",
        ClientPlatform::Androidtv,
    ),
    (
        "jellyfin androidtv",
        "Jellyfin Android TV",
        ClientPlatform::Androidtv,
    ),
    (
        "jellyfin android",
        "Jellyfin Android",
        ClientPlatform::Android,
    ),
    ("jellyfin ios", "Jellyfin iOS", ClientPlatform::Ios),
    ("jellyfin mobile (ios)", "Jellyfin iOS", ClientPlatform::Ios),
    ("jellyfin mobile", "Jellyfin Mobile", ClientPlatform::Other),
    (
        "jellyfin media player",
        "Jellyfin Media Player",
        ClientPlatform::Pc,
    ),
    (
        "jellyfin desktop",
        "Jellyfin Media Player",
        ClientPlatform::Pc,
    ),
    ("jellyfin roku", "Jellyfin Roku", ClientPlatform::Tv),
    ("jellyfin webos", "Jellyfin webOS", ClientPlatform::Tv),
    ("jellyfin tizen", "Jellyfin Tizen", ClientPlatform::Tv),
    ("jellyfin web", "Jellyfin Web", ClientPlatform::Web),
    ("jellyfin vue", "Jellyfin Vue", ClientPlatform::Web),
    ("emby web", "Emby Web", ClientPlatform::Web),
    ("emby theater", "Emby Theater", ClientPlatform::Pc),
    (
        "emby for android tv",
        "Emby Android TV",
        ClientPlatform::Androidtv,
    ),
    (
        "emby android tv",
        "Emby Android TV",
        ClientPlatform::Androidtv,
    ),
    ("emby for android", "Emby Android", ClientPlatform::Android),
    ("emby android", "Emby Android", ClientPlatform::Android),
    ("emby for ios", "Emby iOS", ClientPlatform::Ios),
    ("emby ios", "Emby iOS", ClientPlatform::Ios),
    ("emby for macos", "Emby macOS", ClientPlatform::Macos),
    ("emby macos", "Emby macOS", ClientPlatform::Macos),
    ("emby for windows", "Emby Windows", ClientPlatform::Windows),
    ("emby windows", "Emby Windows", ClientPlatform::Windows),
    ("emby for apple tv", "Emby Apple TV", ClientPlatform::Tvos),
    ("emby appletv", "Emby Apple TV", ClientPlatform::Tvos),
    ("emby", "Emby", ClientPlatform::Other),
    ("yambytv", "Yamby", ClientPlatform::Androidtv),
    ("yamby tv", "Yamby", ClientPlatform::Androidtv),
    ("yamby", "Yamby", ClientPlatform::Android),
    ("hillstv", "Hills", ClientPlatform::Androidtv),
    ("hills tv", "Hills", ClientPlatform::Androidtv),
    ("hills", "Hills", ClientPlatform::Other),
    ("capyplayer tv", "CapyPlayer", ClientPlatform::Androidtv),
    ("capyplayer", "CapyPlayer", ClientPlatform::Other),
    ("floeplayer", "FloePlayer", ClientPlatform::Other),
    ("infuse", "Infuse", ClientPlatform::Other),
    ("vidhub", "VidHub", ClientPlatform::Other),
    ("senplayer", "SenPlayer", ClientPlatform::Ios),
    ("fileball", "Fileball", ClientPlatform::Ios),
    ("forward", "Forward", ClientPlatform::Ios),
    ("swiftfin", "Swiftfin", ClientPlatform::Ios),
    ("afusekt tv", "AfuseKt", ClientPlatform::Androidtv),
    ("afusekt", "AfuseKt", ClientPlatform::Android),
    ("findroid", "Findroid", ClientPlatform::Android),
    ("streamyfin", "Streamyfin", ClientPlatform::Other),
    ("fladder", "Fladder", ClientPlatform::Other),
    ("moonfin", "Moonfin", ClientPlatform::Androidtv),
    ("wholphin", "Wholphin", ClientPlatform::Androidtv),
    ("dune", "Dune", ClientPlatform::Androidtv),
    ("symfonium", "Symfonium", ClientPlatform::Android),
    ("feishin", "Feishin", ClientPlatform::Pc),
    ("tsukimi", "Tsukimi", ClientPlatform::Pc),
    ("iina", "IINA", ClientPlatform::Macos),
    ("potplayer", "PotPlayer", ClientPlatform::Windows),
    ("dandanplay", "Dandanplay", ClientPlatform::Other),
    ("nplayer", "nPlayer", ClientPlatform::Other),
    (
        "nova video player",
        "Nova Video Player",
        ClientPlatform::Android,
    ),
    ("kodi", "Kodi", ClientPlatform::Other),
    ("finamp", "Finamp", ClientPlatform::Other),
    ("vlc", "VLC", ClientPlatform::Other),
    ("mpv", "mpv", ClientPlatform::Pc),
    ("ferrofin admin", "Ferrofin Admin", ClientPlatform::Android),
    ("curl", "curl", ClientPlatform::Other),
    ("aria2", "aria2", ClientPlatform::Other),
    ("wget", "wget", ClientPlatform::Other),
    ("python-requests", "python-requests", ClientPlatform::Other),
];

fn contains_ascii_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = word.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let mut start = 0;
    while start + needle.len() <= bytes.len() {
        let Some(offset) = bytes[start..]
            .windows(needle.len())
            .position(|window| window.eq_ignore_ascii_case(needle))
        else {
            return false;
        };
        let pos = start + offset;
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let end = pos + needle.len();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

fn any_ascii_token(text: &str, mut predicate: impl FnMut(&[u8]) -> bool) -> bool {
    for raw in text.split(|ch: char| {
        !ch.is_ascii()
            || ch.is_ascii_whitespace()
            || matches!(
                ch,
                '/' | '(' | ')' | '[' | ']' | '{' | '}' | ';' | '@' | ':' | '|' | '"' | '\'' | '\\'
            )
    }) {
        let trimmed = raw.trim_matches(['.', ',', '-', '_']);
        if trimmed.len() >= 3 && predicate(trimmed.to_ascii_uppercase().as_bytes()) {
            return true;
        }
    }
    false
}

fn is_digits(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit)
}

fn is_upper(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(u8::is_ascii_uppercase)
}

fn is_alnum(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(u8::is_ascii_alphanumeric)
}

fn two_digits(bytes: &[u8]) -> Option<u8> {
    if bytes.len() == 2 && bytes[0].is_ascii_digit() && bytes[1].is_ascii_digit() {
        Some((bytes[0] - b'0') * 10 + (bytes[1] - b'0'))
    } else {
        None
    }
}

const TVOS_MARKERS: &[&str] = &["apple tv", "appletv", "tvos"];

const ANDROID_TV_MARKERS: &[&str] = &[
    "android tv",
    "androidtv",
    "google tv",
    "googletv",
    "chromecast",
    "shield",
    "mi box",
    "mibox",
    "mi tv",
    "mitv",
    "redmi tv",
    "bravia",
    "fire tv",
    "firetv",
    "hills tv",
    "yamby tv",
    "capyplayer tv",
    "afusekt tv",
    "zidoo",
    "ugoos",
    "homatics",
    "dunehd",
    "dune hd",
    "dangbei",
    "xgimi",
    "jmgo",
    "formovie",
    "fengmi",
    "onn. 4k",
    "onn 4k",
    "mecool",
    "himedia",
    "eversolo",
    "hisense tv",
    "tcl tv",
    "skyworth",
];

const OTHER_TV_MARKERS: &[&str] = &[
    "webos",
    "tizen",
    "vidaa",
    "roku",
    "vidhub tv",
    "coreelec",
    "libreelec",
    "osmc",
    "huawei vision",
    "honor vision",
    "智慧屏",
    "电视",
];

const IOS_MARKERS: &[&str] = &[
    "iphone",
    "ipod",
    "iphone os",
    " ios",
    "-ios",
    "_ios",
    "(ios)",
    "/ios",
    "realitydevice",
    "visionos",
    "vision pro",
];

const MACOS_MARKERS: &[&str] = &[
    "macos",
    "mac os",
    "macintosh",
    "macbook",
    "mac mini",
    "macmini",
    "mac studio",
    "macstudio",
    "mac pro",
    "macpro",
    "imac",
    "os x",
    "osx",
];

const ANDROID_RUNTIME_MARKERS: &[&str] = &[
    "android",
    "dalvik/",
    "exoplayer",
    "media3",
    "harmonyos",
    "openharmony",
    "ohos",
    "coloros",
    "miui",
    "hyperos",
    "originos",
    "funtouch",
    "flyme",
    "magicui",
    "magicos",
    "emui",
    "one ui",
    "oxygenos",
    "realmeui",
    "安卓",
];

const WINDOWS_MARKERS: &[&str] = &[
    "windows",
    "win32",
    "win64",
    "wow64",
    "mswindows",
    "win10",
    "win11",
    "-win",
    "_win",
    "(win)",
    "surface pro",
    "surface laptop",
    "surface book",
    "surface go",
    "thinkpad",
    "thinkbook",
    "ideapad",
    "zenbook",
    "vivobook",
    "elitebook",
    "probook",
    "latitude",
    "precision",
    "optiplex",
    "alienware",
    "rog strix",
    "rog zephyrus",
    "tuf gaming",
    "matebook",
    "magicbook",
    "redmibook",
    "xiaomibook",
    "galaxy book",
    "galaxybook",
    "笔记本",
];

const LINUX_MARKERS: &[&str] = &[
    "linux",
    "ubuntu",
    "debian",
    "fedora",
    "archlinux",
    "arch linux",
    "manjaro",
    "opensuse",
    "gentoo",
    "nixos",
    "alpine",
    "pop!_os",
    "cachyos",
    "endeavouros",
    "steamdeck",
    "steam deck",
    "steamos",
    "bazzite",
    "x11",
    "wayland",
    "chromebook",
    "chromeos",
    "cros",
];

const ANDROID_BRAND_MARKERS: &[&str] = &[
    "galaxy",
    "samsung",
    "xiaomi",
    "redmi",
    "blackshark",
    "black shark",
    "mi pad",
    "mipad",
    "mix fold",
    "mix flip",
    "oppo",
    "oneplus",
    "one plus",
    "realme",
    "find x",
    "find n",
    "vivo",
    "iqoo",
    "huawei",
    "honor",
    "matepad",
    "mate pad",
    "mate xt",
    "mate x",
    "mate 60",
    "mate 70",
    "mate 50",
    "mate 40",
    "mate 30",
    "pura 70",
    "pura 80",
    "magicpad",
    "magic pad",
    "magic v",
    "magic6",
    "magic7",
    "magic5",
    "magic4",
    "pixel",
    "nexus",
    "xperia",
    "motorola",
    "moto g",
    "moto e",
    "moto x",
    "moto s",
    "moto edge",
    "razr",
    "zenfone",
    "rog phone",
    "nubia",
    "redmagic",
    "red magic",
    "meizu",
    "nothing phone",
    "cmf phone",
    "xiaoxin pad",
    "lenovo tab",
    "legion y700",
    "legion tab",
    "smartisan",
    "fairphone",
    "tecno",
    "infinix",
    "doogee",
    "ulefone",
    "oukitel",
    "blackview",
    "unihertz",
    "aquos",
    "boox",
    "小米",
    "红米",
    "华为",
    "荣耀",
    "真我",
    "一加",
    "三星",
    "魅族",
    "努比亚",
    "红魔",
    "锤子",
    "坚果",
    "小新平板",
];

fn is_android_tv_model_token(b: &[u8]) -> bool {
    if matches!(
        b,
        b"Z9X"
            | b"Z9S"
            | b"Z10PRO"
            | b"Z20PRO"
            | b"Z30PRO"
            | b"Z1000"
            | b"UHD3000"
            | b"UHD5000"
            | b"UHD8000"
            | b"AM6B"
            | b"AM8"
            | b"MBOX"
            | b"MITV"
            | b"MIBOX"
            | b"MIBOX3"
            | b"MIBOX4"
            | b"MIBOXS"
            | b"CCWGTV"
    ) {
        return true;
    }
    // Amazon Fire TV hardware codes: AFTMM, AFTSS, AFTKA, AFTKRT, AFTB, ...
    if b.starts_with(b"AFT") && (4..=10).contains(&b.len()) && is_alnum(&b[3..]) {
        return true;
    }
    // Xiaomi Mi Box: MDZ-16-AB, MDZ-22-AB, MDZ-28-AA
    if b.len() == 9
        && b.starts_with(b"MDZ-")
        && is_digits(&b[4..6])
        && b[6] == b'-'
        && is_upper(&b[7..9])
    {
        return true;
    }
    // Sony Bravia TV: XR-65A95L, KD-55X90J, KDL-42W700B, XBR-55X900H
    for prefix in [b"XR-".as_slice(), b"KD-", b"KDL-", b"XBR-"] {
        if let Some(rest) = b.strip_prefix(prefix)
            && rest.len() >= 5
            && is_digits(&rest[..2])
            && rest[2].is_ascii_uppercase()
            && is_alnum(&rest[3..])
        {
            return true;
        }
    }
    false
}

fn is_other_tv_model_token(b: &[u8]) -> bool {
    if b == b"ROKU" {
        return true;
    }
    // LG Smart TV: OLED65C3, QNED80
    if let Some(rest) = b.strip_prefix(b"OLED")
        && rest.len() >= 4
        && is_digits(&rest[..2])
        && rest[2].is_ascii_uppercase()
        && rest[3].is_ascii_digit()
    {
        return true;
    }
    if let Some(rest) = b.strip_prefix(b"QNED")
        && rest.len() >= 2
        && is_digits(&rest[..2])
    {
        return true;
    }
    // Samsung Smart TV: QA65S95C, QN55Q80C, UA55TU8000, UE55NU7100, UN55TU7000
    if b.len() >= 6
        && matches!(&b[..2], b"QA" | b"QN" | b"UA" | b"UE" | b"UN")
        && is_digits(&b[2..4])
        && b[4].is_ascii_uppercase()
        && is_alnum(&b[5..])
    {
        return true;
    }
    false
}

fn is_apple_mac_model_token(b: &[u8]) -> bool {
    let Some(rest) = b.strip_prefix(b"MAC") else {
        return false;
    };
    let Some(comma) = rest.iter().position(|&c| c == b',') else {
        return false;
    };
    let (major, minor) = (&rest[..comma], &rest[comma + 1..]);
    (1..=2).contains(&major.len())
        && (1..=2).contains(&minor.len())
        && is_digits(major)
        && is_digits(minor)
}

fn is_windows_hostname_token(b: &[u8]) -> bool {
    for (prefix, min_len, max_len, digits_only) in [
        (b"DESKTOP-".as_slice(), 5usize, 15usize, false),
        (b"LAPTOP-", 5, 15, false),
        (b"WIN-", 6, 15, false),
        (b"WORKSTATION-", 3, 15, false),
        (b"PC-", 8, 16, true),
    ] {
        if let Some(rest) = b.strip_prefix(prefix)
            && (min_len..=max_len).contains(&rest.len())
            && if digits_only {
                is_digits(rest)
            } else {
                is_alnum(rest)
            }
        {
            return true;
        }
    }
    false
}

fn is_xiaomi_yymm_code(b: &[u8]) -> bool {
    if !(8..=12).contains(&b.len()) || !is_alnum(b) {
        return false;
    }
    if b[0] != b'2' || !(b'1'..=b'9').contains(&b[1]) {
        return false;
    }
    let valid_month = two_digits(&b[2..4]).is_some_and(|month| (1..=12).contains(&month));
    if !valid_month || !b"CGIRJEXYMTS".contains(&b[b.len() - 1]) {
        return false;
    }
    if b.len() <= 9 {
        return is_digits(&b[..b.len() - 1]) && matches!(b[b.len() - 1], b'C' | b'G' | b'I');
    }
    let digits = b.iter().filter(|c| c.is_ascii_digit()).count();
    let letters = b.len() - digits;
    let has_non_hex = b[4..].iter().any(|c| !c.is_ascii_hexdigit());
    let old_10_digit_pair = b.len() == 10 && is_digits(&b[..8]) && is_upper(&b[8..]);
    digits >= 5 && letters >= 2 && (has_non_hex || old_10_digit_pair)
}

fn is_oppo_tenaa_code(b: &[u8], from_device: bool) -> bool {
    if !from_device
        || b.len() != 6
        || b[0] != b'P'
        || !matches!(b[1], b'B'..=b'N' | b'Q'..=b'Z')
        || b[5] != b'0'
    {
        return false;
    }
    // PHB110, PJD110, PKB110, PLK110, PJZ110
    if b[2].is_ascii_uppercase() && is_digits(&b[3..6]) {
        return true;
    }
    // PGEM10, PEEM00, PFEM10, PDEM10, PBEM00, PCAM00
    is_upper(&b[2..4]) && b[4].is_ascii_digit()
}

fn is_huawei_honor_code(b: &[u8]) -> bool {
    let Some(dash) = b.iter().position(|&c| c == b'-') else {
        return false;
    };
    let (prefix, suffix) = (&b[..dash], &b[dash + 1..]);
    if !(3..=4).contains(&prefix.len()) || !is_upper(prefix) || suffix.len() < 3 {
        return false;
    }
    for tag in [
        b"AL".as_slice(),
        b"AN",
        b"TL",
        b"TN",
        b"BD",
        b"DL",
        b"EL",
        b"CL",
    ] {
        if let Some(rest) = suffix.strip_prefix(tag)
            && ((rest.len() == 2 && is_digits(rest))
                || (rest.len() == 3 && is_digits(&rest[..2]) && rest[2].is_ascii_uppercase()))
        {
            return true;
        }
    }
    for tag in [b"LX".as_slice(), b"NX"] {
        if let Some(rest) = suffix.strip_prefix(tag)
            && ((rest.len() == 1 && rest[0].is_ascii_digit())
                || (rest.len() == 2 && rest[0].is_ascii_digit() && rest[1].is_ascii_uppercase()))
        {
            return true;
        }
    }
    if let Some(rest) = suffix.strip_prefix(b"GRP")
        && rest.len() == 2
        && is_digits(rest)
    {
        return true;
    }
    if matches!(suffix[0], b'W' | b'L' | b'N') {
        let rest = &suffix[1..];
        if (rest.len() == 2 && is_digits(rest))
            || (rest.len() == 3 && is_digits(&rest[..2]) && rest[2].is_ascii_uppercase())
        {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_lines)]
fn is_android_model_token(b: &[u8], from_device: bool) -> bool {
    // Realme phones & pads: RMX5010, RMX3820, RMP2102
    if (b.starts_with(b"RMX") || b.starts_with(b"RMP"))
        && ((b.len() == 7 && is_digits(&b[3..7]))
            || (b.len() == 8 && is_digits(&b[3..7]) && b[7].is_ascii_uppercase()))
    {
        return true;
    }
    // OPPO / OnePlus global & pads: CPH2581, OPD2404
    if (b.starts_with(b"CPH") || b.starts_with(b"OPD")) && b.len() == 7 && is_digits(&b[3..7]) {
        return true;
    }
    if is_oppo_tenaa_code(b, from_device) {
        return true;
    }
    // OnePlus older model codes: LE2120, KB2000, NE2210, IN2020, GM1910
    if b.len() == 6
        && matches!(
            &b[..2],
            b"LE"
                | b"KB"
                | b"NE"
                | b"MT"
                | b"IN"
                | b"DE"
                | b"DN"
                | b"EB"
                | b"AC"
                | b"BE"
                | b"GN"
                | b"HD"
                | b"GM"
        )
        && matches!(b[2], b'1' | b'2')
        && is_digits(&b[2..6])
    {
        return true;
    }
    // Samsung Galaxy phones & tablets: SM-S9280, SM-G998B, SM-X910, GT-I9500, SCG25, SC-51E
    if let Some(rest) = b.strip_prefix(b"SM-")
        && (4..=8).contains(&rest.len())
        && rest[0].is_ascii_uppercase()
        && is_digits(&rest[1..4])
        && is_alnum(&rest[4..])
    {
        return true;
    }
    if let Some(rest) = b.strip_prefix(b"GT-")
        && (5..=7).contains(&rest.len())
        && rest[0].is_ascii_uppercase()
        && is_digits(&rest[1..5])
        && is_alnum(&rest[5..])
    {
        return true;
    }
    if (b.len() == 5 && b.starts_with(b"SCG") && is_digits(&b[3..5]))
        || (b.len() == 6
            && b.starts_with(b"SC-")
            && is_digits(&b[3..5])
            && b[5].is_ascii_uppercase())
    {
        return true;
    }
    // Xiaomi / Redmi / POCO modern YYMM & M19/M20/M21 codes
    if is_xiaomi_yymm_code(b) {
        return true;
    }
    if (7..=12).contains(&b.len())
        && b[0] == b'M'
        && matches!(&b[1..3], b"19" | b"20" | b"21")
        && is_digits(&b[3..5])
        && is_alnum(&b[5..])
        && b[b.len() - 1].is_ascii_uppercase()
    {
        return true;
    }
    // vivo / iQOO phones & pads: V2405A, V2324HA, V2307, PD2309, PA2473
    if (5..=7).contains(&b.len())
        && b[0] == b'V'
        && is_digits(&b[1..5])
        && two_digits(&b[1..3]).is_some_and(|year| (18..=29).contains(&year))
        && (b.len() > 5 || from_device)
        && b[5..].iter().all(u8::is_ascii_uppercase)
    {
        return true;
    }
    if (b.starts_with(b"PD") || b.starts_with(b"PA"))
        && ((b.len() == 6 && is_digits(&b[2..6]))
            || (b.len() == 7 && is_digits(&b[2..6]) && b[6].is_ascii_uppercase()))
    {
        return true;
    }
    // Huawei / Honor TENAA & global codes: ALN-AL00, PGT-AN10, BVL-AN16, MRX-W09, VOG-L29
    if is_huawei_honor_code(b) {
        return true;
    }
    // Sony Xperia: XQ-EC72, SO-51E, SOG13
    if (b.len() == 7 && b.starts_with(b"XQ-") && is_upper(&b[3..5]) && is_digits(&b[5..7]))
        || (b.len() == 6
            && b.starts_with(b"SO-")
            && is_digits(&b[3..5])
            && b[5].is_ascii_uppercase())
        || (b.len() == 5 && b.starts_with(b"SOG") && is_digits(&b[3..5]))
    {
        return true;
    }
    // Motorola: XT2401-2, XT2341
    if let Some(rest) = b.strip_prefix(b"XT")
        && ((rest.len() == 4 && is_digits(rest))
            || ((6..=7).contains(&rest.len())
                && is_digits(&rest[..4])
                && rest[4] == b'-'
                && is_digits(&rest[5..])))
    {
        return true;
    }
    // ASUS / ROG Phone: ASUS_AI2401, ASUS_I005DA
    if let Some(rest) = b.strip_prefix(b"ASUS_")
        && (4..=10).contains(&rest.len())
        && is_alnum(rest)
    {
        return true;
    }
    // Nubia / RedMagic: NX729J, NX769J
    if b.len() == 6 && b.starts_with(b"NX") && is_digits(&b[2..5]) && b[5].is_ascii_uppercase() {
        return true;
    }
    // Meizu: M481Q, M468Q, M381Q, M281Q
    if b.len() == 5
        && b[0] == b'M'
        && (b'1'..=b'9').contains(&b[1])
        && is_digits(&b[2..4])
        && matches!(b[4], b'Q' | b'H')
    {
        return true;
    }
    // Lenovo tablets & Legion phone: TB371FC, TB320FC, TB-J716F, L71061
    if let Some(rest) = b.strip_prefix(b"TB-")
        && (5..=6).contains(&rest.len())
        && rest[0].is_ascii_uppercase()
        && is_digits(&rest[1..4])
        && is_upper(&rest[4..])
    {
        return true;
    }
    if let Some(rest) = b.strip_prefix(b"TB")
        && (4..=5).contains(&rest.len())
        && is_digits(&rest[..3])
        && is_upper(&rest[3..])
    {
        return true;
    }
    if b.len() == 6 && b.starts_with(b"L7") && is_digits(&b[2..6]) {
        return true;
    }
    // Nothing / CMF Phone
    if matches!(b, b"A063" | b"A065" | b"A142" | b"A015" | b"A059") {
        return true;
    }
    // Sharp AQUOS: SH-51E, SH-M25, SHG12
    if (b.len() == 6 && b.starts_with(b"SH-") && is_digits(&b[3..5]) && b[5].is_ascii_uppercase())
        || (b.len() == 6 && b.starts_with(b"SH-M") && is_digits(&b[4..6]))
        || (b.len() == 5 && b.starts_with(b"SHG") && is_digits(&b[3..5]))
    {
        return true;
    }
    // Black Shark / Smartisan: KLE-A0, PRS-A0, KTUS-A0, DT2002C
    if (b.starts_with(b"KLE-") || b.starts_with(b"PRS-") || b.starts_with(b"KTUS-"))
        && b.len() >= 6
        && b[b.len() - 2].is_ascii_uppercase()
        && b[b.len() - 1].is_ascii_digit()
    {
        return true;
    }
    if b.starts_with(b"DT")
        && ((b.len() == 6 && is_digits(&b[2..6]))
            || (b.len() == 7 && is_digits(&b[2..6]) && b[6].is_ascii_uppercase()))
    {
        return true;
    }
    false
}

fn detect_platform(
    claim: &str,
    device_key: &str,
    agent: &str,
    default_platform: ClientPlatform,
    browser: bool,
) -> ClientPlatform {
    let fields = [claim, device_key, agent];
    let has = |markers: &[&str]| {
        markers
            .iter()
            .any(|mark| fields.iter().any(|value| value.contains(mark)))
    };

    if is_web_client(claim) || default_platform == ClientPlatform::Web || browser {
        return ClientPlatform::Web;
    }
    if default_platform == ClientPlatform::Tvos || has(TVOS_MARKERS) {
        return ClientPlatform::Tvos;
    }
    if default_platform == ClientPlatform::Androidtv
        || has(ANDROID_TV_MARKERS)
        || any_ascii_token(device_key, is_android_tv_model_token)
        || any_ascii_token(agent, is_android_tv_model_token)
    {
        return ClientPlatform::Androidtv;
    }
    if default_platform == ClientPlatform::Tv
        || claim.ends_with(" tv")
        || claim.ends_with("-tv")
        || claim.ends_with("_tv")
        || has(OTHER_TV_MARKERS)
        || any_ascii_token(device_key, is_other_tv_model_token)
        || any_ascii_token(agent, is_other_tv_model_token)
    {
        return ClientPlatform::Tv;
    }
    // Check iPadOS before iOS and macOS because iPad UAs contain "like Mac OS X".
    if has(&["ipad", "ipados"]) {
        return ClientPlatform::Ipados;
    }
    // Check iOS before macOS because iPhone UAs contain "like Mac OS X".
    if has(IOS_MARKERS)
        || device_key == "ios"
        || claim == "ios"
        || (agent.contains("cfnetwork/") && agent.contains("mobile/"))
    {
        return ClientPlatform::Ios;
    }
    // Apple macOS: explicit OS, Mac product lines, Mac\d+,\d+ hardware IDs, or standalone "mac".
    if has(MACOS_MARKERS)
        || any_ascii_token(device_key, is_apple_mac_model_token)
        || any_ascii_token(agent, is_apple_mac_model_token)
        || contains_ascii_word(claim, "mac")
        || contains_ascii_word(device_key, "mac")
    {
        return ClientPlatform::Macos;
    }
    // Explicit Android / HarmonyOS markers (before Linux; Android UAs say "Linux; Android").
    if has(ANDROID_RUNTIME_MARKERS) {
        return ClientPlatform::Android;
    }
    // Windows desktops & laptops (before Android brands so MateBook/RedmiBook/VivoBook stay Windows).
    if has(WINDOWS_MARKERS)
        || any_ascii_token(device_key, is_windows_hostname_token)
        || any_ascii_token(agent, is_windows_hostname_token)
    {
        return ClientPlatform::Windows;
    }
    // Linux desktops, handhelds, and ChromeOS.
    if has(LINUX_MARKERS) {
        return ClientPlatform::Linux;
    }
    // Reverse-infer Android from OEM hardware model codes and brand/series device names.
    if any_ascii_token(device_key, |tok| is_android_model_token(tok, true))
        || any_ascii_token(agent, |tok| is_android_model_token(tok, false))
        || has(ANDROID_BRAND_MARKERS)
        || contains_ascii_word(device_key, "poco")
        || contains_ascii_word(device_key, "zte")
        || contains_ascii_word(device_key, "reno")
        || agent.contains("okhttp/")
    {
        return ClientPlatform::Android;
    }
    if has(&["desktop"]) {
        return ClientPlatform::Pc;
    }
    default_platform
}

/// Classifies the application and device independently from reported attributes.
#[must_use]
pub fn classify_client(client: &str, device: &str, user_agent: &str) -> ClientProfile {
    let raw_client = bounded(client);
    let device = bounded(device);
    let claim = raw_client.to_ascii_lowercase();
    let device_key = device.to_ascii_lowercase();
    let user_agent: String = user_agent.trim().chars().take(320).collect();
    let agent = user_agent.to_ascii_lowercase();
    let source = if claim.is_empty() { &agent } else { &claim };
    let identified = KNOWN_APPS
        .iter()
        .find(|(alias, _, _)| starts_with_alias(source, alias));
    let default_platform = identified.map_or(ClientPlatform::Other, |(_, _, platform)| *platform);
    let browser = claim.is_empty() && identified.is_none() && agent.starts_with("mozilla/");
    let platform = detect_platform(&claim, &device_key, &agent, default_platform, browser);
    let app = if let Some((_, canonical, _)) = identified {
        (*canonical).to_owned()
    } else if !raw_client.is_empty() {
        raw_client.clone()
    } else if browser {
        "Browser".to_owned()
    } else {
        "Unknown".to_owned()
    };
    ClientProfile {
        platform,
        app,
        raw_client,
        device,
        user_agent,
    }
}

fn matches_rule(rule: &ClientAccessRule, profile: &ClientProfile) -> bool {
    let value = rule.value.trim();
    if value.is_empty() {
        return false;
    }
    match rule.kind {
        ClientRuleKind::App => profile.app.eq_ignore_ascii_case(value),
        ClientRuleKind::Platform => {
            if value.eq_ignore_ascii_case("pc") {
                matches!(
                    profile.platform,
                    ClientPlatform::Pc
                        | ClientPlatform::Windows
                        | ClientPlatform::Macos
                        | ClientPlatform::Linux
                )
            } else if value.eq_ignore_ascii_case("tv") {
                matches!(
                    profile.platform,
                    ClientPlatform::Tv | ClientPlatform::Tvos | ClientPlatform::Androidtv
                )
            } else {
                profile.platform.as_str().eq_ignore_ascii_case(value)
            }
        }
        ClientRuleKind::Keyword => [&profile.raw_client, &profile.device, &profile.user_agent]
            .iter()
            .any(|text| {
                text.as_bytes()
                    .windows(value.len())
                    .any(|part| part.eq_ignore_ascii_case(value.as_bytes()))
            }),
    }
}

/// Evaluates the effective access rules for a regular user.
#[must_use]
pub fn allows(settings: &ClientAccessSettings, profile: &ClientProfile) -> bool {
    if !settings.allow_web_login
        && (is_web_client(&profile.raw_client) || profile.platform == ClientPlatform::Web)
    {
        return false;
    }
    match settings.mode {
        ClientAccessMode::Disabled => true,
        ClientAccessMode::Blacklist => !settings
            .blacklist
            .iter()
            .any(|rule| matches_rule(rule, profile)),
        ClientAccessMode::Whitelist => settings
            .whitelist
            .iter()
            .any(|rule| matches_rule(rule, profile)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_app_aliases_independently_of_device() {
        for (client, device, agent, app, platform) in [
            (
                "InFuSe-Direct",
                "AppleTV",
                "",
                "Infuse",
                ClientPlatform::Tvos,
            ),
            (
                "Infuse-Library",
                "iPad",
                "",
                "Infuse",
                ClientPlatform::Ipados,
            ),
            ("Infuse", "Macintosh", "", "Infuse", ClientPlatform::Macos),
            (
                "yamby-android",
                "Pixel",
                "",
                "Yamby",
                ClientPlatform::Android,
            ),
            (
                "Hills TV",
                "Chromecast",
                "",
                "Hills",
                ClientPlatform::Androidtv,
            ),
            (
                "SomePlayer",
                "iPhone",
                "",
                "SomePlayer",
                ClientPlatform::Ios,
            ),
            ("", "", "curl/8", "curl", ClientPlatform::Other),
            (
                "",
                "",
                "Mozilla/5.0 (Windows NT 10.0)",
                "Browser",
                ClientPlatform::Web,
            ),
            ("", "", "", "Unknown", ClientPlatform::Other),
            (
                "Ferrofin Admin",
                "",
                "",
                "Ferrofin Admin",
                ClientPlatform::Android,
            ),
        ] {
            let profile = classify_client(client, device, agent);
            assert_eq!((profile.app.as_str(), profile.platform), (app, platform));
        }
    }

    #[test]
    fn reverse_infers_platforms_from_device_models_and_hostnames() {
        for (client, device, agent, platform) in [
            // Android OEM hardware model codes without any Android UA header.
            (
                "CapyPlayer",
                "RMX5010",
                "CapyPlayer/1.2.1",
                ClientPlatform::Android,
            ),
            ("Hills", "SM-S9280", "Hills/2.0", ClientPlatform::Android),
            ("Hills", "SM-X910", "", ClientPlatform::Android),
            (
                "CapyPlayer",
                "23127PN0CC",
                "CapyPlayer/1.2.1",
                ClientPlatform::Android,
            ),
            ("CapyPlayer", "2407FRK8EC", "", ClientPlatform::Android),
            ("CapyPlayer", "2211133C", "", ClientPlatform::Android),
            ("CapyPlayer", "M2102K1C", "", ClientPlatform::Android),
            ("VidHub", "V2405A", "VidHub/1.5", ClientPlatform::Android),
            ("VidHub", "V2324HA", "", ClientPlatform::Android),
            ("CapyPlayer", "CPH2581", "", ClientPlatform::Android),
            ("CapyPlayer", "OPD2404", "", ClientPlatform::Android),
            ("CapyPlayer", "PGEM10", "", ClientPlatform::Android),
            ("CapyPlayer", "PHB110", "", ClientPlatform::Android),
            ("CapyPlayer", "PJD110", "", ClientPlatform::Android),
            ("CapyPlayer", "LE2120", "", ClientPlatform::Android),
            ("CapyPlayer", "ALN-AL00", "", ClientPlatform::Android),
            ("CapyPlayer", "PGT-AN10", "", ClientPlatform::Android),
            ("CapyPlayer", "MRX-W09", "", ClientPlatform::Android),
            ("CapyPlayer", "XQ-EC72", "", ClientPlatform::Android),
            ("CapyPlayer", "XT2401-2", "", ClientPlatform::Android),
            ("CapyPlayer", "ASUS_AI2401", "", ClientPlatform::Android),
            ("CapyPlayer", "NX729J", "", ClientPlatform::Android),
            ("CapyPlayer", "M481Q", "", ClientPlatform::Android),
            ("CapyPlayer", "TB371FC", "", ClientPlatform::Android),
            ("CapyPlayer", "A065", "", ClientPlatform::Android),
            ("CapyPlayer", "酥酥的RMX5010", "", ClientPlatform::Android),
            ("CapyPlayer", "小米14 Pro", "", ClientPlatform::Android),
            (
                "SomePlayer",
                "Unknown",
                "okhttp/4.12.0",
                ClientPlatform::Android,
            ),
            // Apple iOS / iPadOS / macOS / Apple TV.
            (
                "CapyPlayer",
                "iPhone17,1",
                "CapyPlayer/1.2.1",
                ClientPlatform::Ios,
            ),
            ("CapyPlayer", "张三的iPhone", "", ClientPlatform::Ios),
            ("CapyPlayer", "iPad16,3", "", ClientPlatform::Ipados),
            (
                "SomeApp",
                "Mozilla/5.0 (iPad; CPU OS 17_4 like Mac OS X)",
                "",
                ClientPlatform::Ipados,
            ),
            ("Infuse", "Mac15,10", "", ClientPlatform::Macos),
            ("Infuse", "张三的MacBook Pro", "", ClientPlatform::Macos),
            ("Infuse", "张三的Mac", "", ClientPlatform::Macos),
            ("Infuse", "AppleTV14,1", "", ClientPlatform::Tvos),
            // Windows laptops/hostnames must not be misclassified as Android.
            (
                "FloePlayer",
                "DESKTOP-8K2P9Q1",
                "FloePlayer/1.0",
                ClientPlatform::Windows,
            ),
            ("FloePlayer", "LAPTOP-AB12CD3", "", ClientPlatform::Windows),
            ("FloePlayer", "MateBook X Pro", "", ClientPlatform::Windows),
            (
                "FloePlayer",
                "RedmiBook Pro 16",
                "",
                ClientPlatform::Windows,
            ),
            ("FloePlayer", "VivoBook 15", "", ClientPlatform::Windows),
            ("FloePlayer", "Galaxy Book4", "", ClientPlatform::Windows),
            // Linux & TV boxes.
            ("Kodi", "SteamDeck", "", ClientPlatform::Linux),
            (
                "Kodi",
                "CoreELEC",
                "Kodi/21.0 (X11; Linux aarch64)",
                ClientPlatform::Tv,
            ),
            ("Kodi", "AFTMM", "", ClientPlatform::Androidtv),
            ("Kodi", "XR-65A95L", "", ClientPlatform::Androidtv),
            ("Kodi", "MDZ-22-AB", "", ClientPlatform::Androidtv),
            ("Kodi", "OLED65C3", "", ClientPlatform::Tv),
            // Guard against false positives on generic words / version strings.
            ("MyApp", "emacs-host", "MyApp/v2024", ClientPlatform::Other),
            ("MyApp", "machine-01", "MyApp/1.0", ClientPlatform::Other),
        ] {
            let profile = classify_client(client, device, agent);
            assert_eq!(
                profile.platform, platform,
                "client={client:?} device={device:?} agent={agent:?}"
            );
        }
    }

    #[test]
    fn legacy_pc_platform_rule_matches_windows_macos_and_linux() {
        let settings = ClientAccessSettings {
            mode: ClientAccessMode::Whitelist,
            whitelist: vec![ClientAccessRule {
                kind: ClientRuleKind::Platform,
                value: "pc".to_owned(),
            }],
            ..Default::default()
        };
        assert!(allows(
            &settings,
            &classify_client("FloePlayer", "DESKTOP-8K2P9Q1", "")
        ));
        assert!(allows(
            &settings,
            &classify_client("Infuse", "Mac15,10", "")
        ));
        assert!(allows(&settings, &classify_client("Kodi", "SteamDeck", "")));
        assert!(!allows(
            &settings,
            &classify_client("CapyPlayer", "RMX5010", "")
        ));
        assert!(!allows(
            &settings,
            &classify_client("Infuse", "iPad16,3", "")
        ));

        let tv_settings = ClientAccessSettings {
            mode: ClientAccessMode::Whitelist,
            whitelist: vec![ClientAccessRule {
                kind: ClientRuleKind::Platform,
                value: "tv".to_owned(),
            }],
            ..Default::default()
        };
        assert!(allows(
            &tv_settings,
            &classify_client("Infuse", "AppleTV14,1", "")
        ));
        assert!(allows(&tv_settings, &classify_client("Kodi", "AFTMM", "")));
        assert!(allows(
            &tv_settings,
            &classify_client("Kodi", "OLED65C3", "")
        ));
        assert!(!allows(
            &tv_settings,
            &classify_client("CapyPlayer", "RMX5010", "")
        ));
    }

    #[test]
    fn web_toggle_and_active_list_apply_together() {
        let mut settings = ClientAccessSettings {
            allow_web_login: false,
            mode: ClientAccessMode::Whitelist,
            whitelist: vec![
                ClientAccessRule {
                    kind: ClientRuleKind::App,
                    value: "INFUSE".to_owned(),
                },
                ClientAccessRule {
                    kind: ClientRuleKind::Platform,
                    value: "web".to_owned(),
                },
            ],
            ..Default::default()
        };
        assert!(allows(
            &settings,
            &classify_client("Infuse-Direct", "Apple TV", "")
        ));
        assert!(!allows(
            &settings,
            &classify_client("Jellyfin Web", "Chrome", "")
        ));
        assert!(!allows(&settings, &ClientProfile::default()));
        settings.allow_unknown = true;
        assert!(!allows(&settings, &ClientProfile::default()));
        settings.mode = ClientAccessMode::Blacklist;
        settings.blacklist.push(ClientAccessRule {
            kind: ClientRuleKind::Keyword,
            value: "PYTHON-REQUESTS".to_owned(),
        });
        assert!(!allows(
            &settings,
            &classify_client("Unlisted app", "", "python-requests/2")
        ));
        assert!(allows(&settings, &classify_client("Unlisted app", "", "")));
    }
}
