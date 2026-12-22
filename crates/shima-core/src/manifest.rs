//! Plugin manifest `shima-plugin.json` (root of the plugin folder): identity, entry point,
//! activation, declared permissions, `open_uri` schemes, Job limits and the settings schema
//! (whose `writeOnly` fields are the secrets the plugin may read). Unknown fields are rejected,
//! so a typo never silently drops a permission or a limit.

use crate::protocol::PROTOCOL_VERSION;
use crate::settings::{Schema, SchemaDoc, device_name};
use crate::validate::scheme_allowed;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fmt;

pub const FILE_NAME: &str = "shima-plugin.json";
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_ARGS: usize = 16;
/// Characters (code points), like the JSON Schema's `maxLength`.
const MAX_ARG_CHARS: usize = 1024;
/// `CreateProcessW`'s command-line cap in UTF-16 units, terminating NUL included.
pub const MAX_COMMAND_LINE: usize = 32_767;
/// Room kept for the program path when the manifest is checked (it is resolved only at start).
const PROGRAM_RESERVE: usize = 260;
const MAX_DESCRIPTION_CHARS: usize = 1024;
const MAX_SCHEMES: usize = 16;
const MAX_HOSTS: usize = 16;
/// Permissions a manifest may declare. The host enforces `alerts`, `secrets` and `secrets.write`;
/// the others are consented now and enforced by the phases that add their methods (`network` and
/// `files.*` are declarative only: a native process can't be held to them).
pub const PERMISSIONS: [&str; 10] =
    ["alerts", "secrets", "secrets.write", "notifications.read", "media", "openUrl", "clipboard.write", "network", "files.read", "files.write"];

/// Job Object limits for the whole plugin (all its processes together): defaults (decision P8)
/// and the most a manifest may ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub memory_mb: u32,
    pub cpu_percent: u32,
    pub processes: u32,
}

impl Limits {
    pub const DEFAULT: Limits = Limits { memory_mb: 256, cpu_percent: 10, processes: 8 };
    pub const MAX: Limits = Limits { memory_mb: 1024, cpu_percent: 50, processes: 16 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Activation {
    Startup,
    /// Started the first time the island expands (F2b), or on an action (F2d).
    OnDemand,
}

/// Interpreters a plugin may name instead of an exe (decision P4); resolved from `PATH`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Interpreter {
    Python,
    Node,
    Uv,
}

impl Interpreter {
    /// The manifest's spelling. Part of the persisted consent hash: never derive it from `Debug`.
    pub fn as_str(self) -> &'static str {
        match self {
            Interpreter::Python => "python",
            Interpreter::Node => "node",
            Interpreter::Uv => "uv",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Program {
    /// `.exe` path relative to the plugin folder, `/` or `\` separated.
    Exe(String),
    Interpreter(Interpreter),
    /// Compiled into Shima and run in its process ([`parse_builtin`] only).
    Builtin,
}

impl Program {
    /// As the manifest writes it (the exe's relative path or the interpreter's name).
    pub fn as_str(&self) -> &str {
        match self {
            Program::Exe(p) => p,
            Program::Interpreter(i) => i.as_str(),
            Program::Builtin => BUILTIN_ENTRY,
        }
    }
}

impl Entry {
    /// The entry as one command line, unresolved (what the manifest asks to run).
    pub fn display(&self) -> String {
        command_line(self.program.as_str(), &self.args)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub program: Program,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub version: String,
    pub entry: Entry,
    pub activation: Activation,
    pub permissions: Vec<String>,
    pub uri_schemes: Vec<String>,
    /// `network.hosts`: where the plugin says it connects (declarative, like `network`; shown in
    /// shima-settings and the consent dialog).
    pub network_hosts: Vec<String>,
    pub limits: Limits,
    pub settings: Schema,
}

impl Manifest {
    pub fn allows(&self, permission: &str) -> bool {
        self.permissions.iter().any(|p| p == permission)
    }

    /// The `open_uri` schemes views and alerts may use (`validate::Schemes`).
    pub fn schemes(&self) -> Vec<&str> {
        self.uri_schemes.iter().map(String::as_str).collect()
    }

    /// SHA-256 (hex) of what the user consents to: id, entry (program and args), permissions,
    /// `uriSchemes`, limits and the secret keys. Name, description, version and the other
    /// settings don't change what the plugin may do, so they don't ask for consent again. The
    /// program's own bytes are not covered either: hashing them would ask for a new approval on
    /// every build, so the consent dialog says that updating its files is not re-checked.
    pub fn consent_hash(&self) -> String {
        let sorted = |v: &[String]| {
            let mut v = v.to_vec();
            v.sort();
            v
        };
        let l = self.limits;
        let mut canonical = json!({
            "id": self.id,
            "program": self.entry.program.as_str().replace('\\', "/"),
            "args": self.entry.args,
            "permissions": sorted(&self.permissions),
            "uriSchemes": sorted(&self.uri_schemes),
            "limits": [l.memory_mb, l.cpu_percent, l.processes],
            "secrets": sorted(&self.settings.secret_keys().map(String::from).collect::<Vec<_>>()),
        });
        // Only when declared: manifests without hosts keep the hash (and the consent) they had.
        if !self.network_hosts.is_empty() {
            canonical["networkHosts"] = sorted(&self.network_hosts).into();
        }
        sha256_hex(canonical.to_string().as_bytes())
    }
}

/// SHA-256 of `bytes` (the tray icon's GUID is cut from it).
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Lowercase hex SHA-256 (consent hashes, names derived from a path).
pub fn sha256_hex(bytes: &[u8]) -> String {
    sha256(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestError(pub String);

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{FILE_NAME}: {}", self.0)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Raw {
    id: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    version: String,
    shima_api: u32,
    #[serde(default)]
    min_shima_version: Option<String>,
    entry: RawEntry,
    #[serde(default = "startup")]
    activation: Activation,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    uri_schemes: Vec<String>,
    #[serde(default)]
    network: Option<RawNetwork>,
    #[serde(default)]
    limits: RawLimits,
    #[serde(default)]
    settings: Option<SchemaDoc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNetwork {
    hosts: Vec<String>,
}

/// A bare DNS name (`api.example.org`): no scheme, port, path or wildcard, and no IPv4 address
/// (a numeric last label; no top-level domain is all digits).
fn host_ok(h: &str) -> bool {
    h.len() <= 253
        && h.split('.').count() >= 2
        && !h.rsplit('.').next().is_some_and(|tld| tld.bytes().all(|c| c.is_ascii_digit()))
        && h.split('.').all(|l| {
            (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

fn startup() -> Activation {
    Activation::Startup
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawEntry {
    Exe(String),
    Command(RawCommand),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCommand {
    command: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawLimits {
    #[serde(rename = "memoryMB")]
    memory_mb: Option<u32>,
    cpu_percent: Option<u32>,
    processes: Option<u32>,
}

/// `^[a-z][a-z0-9.-]{0,63}$` and no Windows device name before the first `.`: plugin ids name
/// folders, files and pipe arguments.
pub fn id_ok(id: &str) -> bool {
    id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        && !id.split('.').next().is_some_and(device_name)
}

/// No control or bidirectional-override characters: the consent dialog shows the text as is, so
/// a line break or a right-to-left override could fake rows in it.
fn plain(s: &str) -> bool {
    !s.chars().any(|c| c.is_control() || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
}

/// `major.minor.patch` with an optional `-pre` / `+build` suffix (ignored), at most 64 characters
/// of `[0-9A-Za-z.+-]` (semver §9-10): the version is shown in the consent dialog.
fn semver(s: &str) -> Option<(u64, u64, u64)> {
    if s.len() > 64 || !s.chars().all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c)) {
        return None;
    }
    let core = s.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

fn exe_path_ok(p: &str) -> bool {
    let segs: Vec<&str> = p.split(['/', '\\']).collect();
    p.to_ascii_lowercase().ends_with(".exe") && !p.contains(':') && segs.iter().all(|s| !s.is_empty() && *s != "." && *s != "..")
}

/// `CreateProcessW` command line: MSVCRT quoting rules, so each argument reaches the child's
/// `argv` unchanged.
pub fn command_line(program: &str, args: &[String]) -> String {
    let mut out = String::new();
    for (i, a) in std::iter::once(program).chain(args.iter().map(String::as_str)).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            out.push_str(a);
            continue;
        }
        out.push('"');
        let mut slashes = 0;
        for c in a.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                    out.push('"');
                    slashes = 0;
                }
                _ => {
                    out.extend(std::iter::repeat_n('\\', slashes));
                    out.push(c);
                    slashes = 0;
                }
            }
        }
        out.extend(std::iter::repeat_n('\\', slashes * 2));
        out.push('"');
    }
    out
}

/// UTF-16 units `CreateProcessW` needs for this command line, terminating NUL included.
pub fn command_line_units(program: &str, args: &[String]) -> usize {
    command_line(program, args).encode_utf16().count() + 1
}

/// Parse and validate. `host_version` is the running Shima's version (for `minShimaVersion`).
pub fn parse(bytes: &[u8], host_version: &str) -> Result<Manifest, ManifestError> {
    parse_as(bytes, host_version, false)
}

/// A built-in plugin's manifest (compiled into Shima): the same fields and checks, plus
/// `"entry": "builtin"`, which a plugin folder's manifest can never use (nothing installed runs
/// inside the island's process). Its `version` is always `host_version`: it ships with Shima, so a
/// second copy in the JSON would only drift on the next bump.
pub fn parse_builtin(bytes: &[u8], host_version: &str) -> Result<Manifest, ManifestError> {
    let mut v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| ManifestError(e.to_string()))?;
    if let Some(o) = v.as_object_mut() {
        o.insert("version".into(), host_version.into());
    }
    parse_as(&serde_json::to_vec(&v).unwrap_or_default(), host_version, true)
}

const BUILTIN_ENTRY: &str = "builtin";

fn parse_as(bytes: &[u8], host_version: &str, builtin: bool) -> Result<Manifest, ManifestError> {
    let bad = |m: String| Err(ManifestError(m));
    if bytes.len() > MAX_MANIFEST_BYTES {
        return bad(format!("larger than {MAX_MANIFEST_BYTES} bytes"));
    }
    let r: Raw = serde_json::from_slice(bytes).map_err(|e| ManifestError(e.to_string()))?;
    if !id_ok(&r.id) {
        return bad(format!("id {:?} must match ^[a-z][a-z0-9.-]{{0,63}}$", r.id));
    }
    if r.name.trim().is_empty() || r.name.chars().count() > 64 || !plain(&r.name) || r.description.as_ref().is_some_and(|d| d.chars().count() > MAX_DESCRIPTION_CHARS) {
        return bad(format!("name must be 1-64 characters, not only spaces, without control or bidi characters, and description at most {MAX_DESCRIPTION_CHARS}"));
    }
    if semver(&r.version).is_none() {
        return bad(format!("version {:?} is not major.minor.patch (at most 64 characters of 0-9 A-Z a-z . + -)", r.version));
    }
    if r.shima_api == 0 || r.shima_api > PROTOCOL_VERSION {
        return bad(format!("shimaApi {} not supported (this host speaks {PROTOCOL_VERSION})", r.shima_api));
    }
    if let Some(min) = &r.min_shima_version
        && semver(min).is_none_or(|m| semver(host_version).is_some_and(|h| m > h))
    {
        return bad(format!("needs Shima {min} or newer (this is {host_version})"));
    }
    let (program, args) = match r.entry {
        RawEntry::Exe(p) => (p, Vec::new()),
        RawEntry::Command(c) => (c.command, c.args),
    };
    let program = match serde_json::from_value::<Interpreter>(program.clone().into()) {
        _ if builtin && program == BUILTIN_ENTRY && args.is_empty() => Program::Builtin,
        _ if builtin => return bad(format!("a built-in's entry is {BUILTIN_ENTRY:?}")),
        Ok(i) => Program::Interpreter(i),
        Err(_) if exe_path_ok(&program) => Program::Exe(program),
        Err(_) => return bad(format!("entry {program:?}: a relative .exe inside the plugin folder, or python / node / uv")),
    };
    if args.len() > MAX_ARGS || args.iter().any(|a| a.chars().count() > MAX_ARG_CHARS || a.contains('\0')) {
        return bad(format!("entry args: at most {MAX_ARGS}, each at most {MAX_ARG_CHARS} characters without NUL"));
    }
    // An empty program still adds its quotes, the space and the NUL: only the path itself is reserved.
    let units = command_line_units("", &args) + PROGRAM_RESERVE;
    if units > MAX_COMMAND_LINE {
        return bad(format!("entry args: quoted, the command line would take {units} UTF-16 units with the program path (Windows allows {MAX_COMMAND_LINE})"));
    }
    let mut seen = Vec::new();
    for p in &r.permissions {
        if !PERMISSIONS.contains(&p.as_str()) || seen.contains(&p) {
            return bad(format!("permission {p:?} unknown or repeated"));
        }
        seen.push(p);
    }
    if r.uri_schemes.len() > MAX_SCHEMES || r.uri_schemes.iter().any(|s| !scheme_allowed(s)) {
        return bad("uriSchemes: up to 16 custom schemes (no http(s), file, ms-*, shell, ...)".into());
    }
    let network_hosts = r.network.map(|n| n.hosts).unwrap_or_default();
    if network_hosts.len() > MAX_HOSTS || !network_hosts.iter().all(|h| host_ok(h)) || (!network_hosts.is_empty() && !r.permissions.iter().any(|p| p == "network")) {
        return bad(format!("network.hosts: up to {MAX_HOSTS} lowercase DNS names (no scheme, port or path), with the network permission"));
    }
    let (d, max) = (Limits::DEFAULT, Limits::MAX);
    let limits = Limits {
        memory_mb: r.limits.memory_mb.unwrap_or(d.memory_mb),
        cpu_percent: r.limits.cpu_percent.unwrap_or(d.cpu_percent),
        processes: r.limits.processes.unwrap_or(d.processes),
    };
    if !(16..=max.memory_mb).contains(&limits.memory_mb) || !(1..=max.cpu_percent).contains(&limits.cpu_percent) || !(1..=max.processes).contains(&limits.processes) {
        return bad(format!("limits over the caps (memoryMB 16-{}, cpuPercent 1-{}, processes 1-{})", max.memory_mb, max.cpu_percent, max.processes));
    }
    let settings = r.settings.map(Schema::from_doc).transpose().map_err(ManifestError)?.unwrap_or_default();
    let has = |p: &str| r.permissions.iter().any(|x| x == p);
    // The consent screen lists secrets under the `secrets` permission: declaring one implies it.
    if (settings.secret_keys().next().is_some() || has("secrets.write")) && !has("secrets") {
        return bad("writeOnly settings (secrets) and secrets.write need the secrets permission".into());
    }
    Ok(Manifest {
        id: r.id,
        name: r.name,
        description: r.description,
        version: r.version,
        entry: Entry { program, args },
        activation: r.activation,
        permissions: r.permissions,
        uri_schemes: r.uri_schemes,
        network_hosts,
        limits,
        settings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_example_manifests_are_valid() {
        let hello = parse(include_bytes!("../../../examples/hello/shima-plugin.json"), "0.1.0").unwrap();
        assert_eq!(hello.entry.program, Program::Exe("hello.exe".into()));
        assert!(hello.allows("alerts"));
        assert_eq!(hello.limits, Limits::DEFAULT);
        assert_eq!(hello.settings.secret_keys().collect::<Vec<_>>(), ["token"]);
        let py = parse(include_bytes!("../../../examples/hello-py/shima-plugin.json"), "0.1.0").unwrap();
        assert_eq!(py.entry.program, Program::Interpreter(Interpreter::Python));
    }

    #[test]
    fn each_rule_rejects() {
        let base = json!({"id": "demo", "name": "Demo", "version": "1.0.0", "shimaApi": 1, "entry": "bin/demo.exe"});
        assert!(parse(base.to_string().as_bytes(), "0.1.0").is_ok());
        let mut long_arg = base.clone();
        long_arg["entry"] = json!({"command": "python", "args": ["é".repeat(MAX_ARG_CHARS)]});
        assert!(parse(long_arg.to_string().as_bytes(), "0.1.0").is_ok(), "the cap counts characters, like the schema");
        for (field, value) in [
            ("id", json!("a/b")),
            ("id", json!("Demo")),
            ("name", json!("  ")),
            ("name", json!("Demo\nPermisos: ninguno")),
            ("name", json!("Demo\u{202E}")),
            ("version", json!("1.0")),
            ("version", json!(format!("1.0.0-{}", "a".repeat(60)))),
            ("version", json!("1.0.0-beta Permisos")),
            ("shimaApi", json!(2)),
            ("minShimaVersion", json!("9.0.0")),
            ("entry", json!("../demo.exe")),
            ("entry", json!("C:\\demo.exe")),
            ("entry", json!("demo.bat")),
            ("entry", json!({"command": "bash", "args": ["x.sh"]})),
            ("entry", json!("builtin")),
            ("entry", json!({"command": "python", "args": ["é".repeat(MAX_ARG_CHARS + 1)]})),
            // Quoting doubles every `"`: 16 such args go over CreateProcessW's 32767.
            ("entry", json!({"command": "python", "args": vec!["\"".repeat(MAX_ARG_CHARS); MAX_ARGS]})),
            ("permissions", json!(["alerts", "root"])),
            ("permissions", json!(["alerts", "alerts"])),
            ("uriSchemes", json!(["https"])),
            ("limits", json!({"memoryMB": 4096})),
            ("limits", json!({"cpuPercent": 0})),
            ("settings", json!({"type": "object", "properties": {"token": {"type": "string", "writeOnly": true}}})),
            ("permissions", json!(["secrets.write"])),
            ("network", json!({"hosts": ["lrclib.net"]})),
            ("unknownField", json!(true)),
        ] {
            let mut m = base.clone();
            m[field] = value.clone();
            assert!(parse(m.to_string().as_bytes(), "0.1.0").is_err(), "{field} = {value}");
        }
    }

    #[test]
    fn the_consent_hash_moves_with_what_the_plugin_may_do_only() {
        let base = json!({"id": "demo", "name": "Demo", "version": "1.0.0", "shimaApi": 1, "entry": "demo.exe", "permissions": ["alerts", "secrets"],
            "settings": {"type": "object", "properties": {"token": {"type": "string", "writeOnly": true}, "greeting": {"type": "string"}}}});
        let hash = |m: &serde_json::Value| parse(m.to_string().as_bytes(), "0.1.0").unwrap().consent_hash();
        let h = hash(&base);
        let mut same = base.clone();
        same["version"] = json!("2.0.0");
        same["name"] = json!("Demo 2");
        same["permissions"] = json!(["secrets", "alerts"]);
        same["settings"]["properties"]["greeting"]["title"] = json!("Saludo");
        assert_eq!(hash(&same), h);
        for (field, value) in [
            ("entry", json!({"command": "demo.exe", "args": ["--x"]})),
            ("permissions", json!(["alerts", "secrets", "clipboard.write"])),
            ("uriSchemes", json!(["example"])),
            ("limits", json!({"memoryMB": 512})),
            ("settings", json!({"type": "object", "properties": {"apiKey": {"type": "string", "writeOnly": true}}})),
        ] {
            let mut m = base.clone();
            m[field] = value;
            assert_ne!(hash(&m), h, "{field}");
        }
        // Declared hosts need the network permission, are bare DNS names, and count in the hash.
        let mut net = base.clone();
        net["permissions"] = json!(["alerts", "secrets", "network"]);
        let without = hash(&net);
        net["network"] = json!({"hosts": ["api.example.org"]});
        assert_ne!(hash(&net), without);
        assert_eq!(parse(net.to_string().as_bytes(), "0.1.0").unwrap().network_hosts, ["api.example.org"]);
        for bad in ["https://api.example.org", "example.org:443", "*.example.org", "Example.org", "localhost", "10.0.0.1", "example.123"] {
            net["network"] = json!({"hosts": [bad]});
            assert!(parse(net.to_string().as_bytes(), "0.1.0").is_err(), "{bad}");
        }
    }

    /// Every approval on disk depends on this value: a change in how the canonical JSON is built
    /// (e.g. a dependency turning on serde_json's `preserve_order`) would send every plugin back
    /// to "Cambió".
    #[test]
    fn the_consent_hash_of_hello_is_pinned() {
        let hello = parse(include_bytes!("../../../examples/hello/shima-plugin.json"), "0.1.0").unwrap();
        assert_eq!(hello.consent_hash(), "334fb59cf654d139a76dbb6c9a735dacae13218be289b3f6fe2656d0317af0c7");
    }

    #[test]
    fn ids_and_secret_keys_never_name_a_windows_device() {
        for name in ["con", "PRN", "aux", "Nul", "com0", "COM9", "lpt1", "com¹", "LPT³"] {
            assert!(device_name(name), "{name}");
        }
        for ok in ["console", "com10", "lpt", "nuls"] {
            assert!(!device_name(ok), "{ok}");
        }
        assert!(!id_ok("nul") && !id_ok("com1.tools") && id_ok("console.tools"));
        assert!(!crate::settings::key_ok("aux") && crate::settings::key_ok("auxToken"));
    }

    #[test]
    fn command_lines_round_trip_through_msvcrt_quoting() {
        let args: Vec<String> = ["plain", "two words", "", r#"say "hi""#, r"C:\my dir\", r"C:\x\", r#"a\"b"#].map(String::from).into();
        assert_eq!(command_line(r"C:\py\python.exe", &args), r#"C:\py\python.exe plain "two words" "" "say \"hi\"" "C:\my dir\\" C:\x\ "a\\\"b""#);
    }
}
