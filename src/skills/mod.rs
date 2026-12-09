//! Skills: prompt packages added to a request when the user's message asks for one.
//!
//! A skill is a folder with a `SKILL.md`, the Agent Skills format other tools use: a `---` frontmatter
//! block (`name`, `description`, and lair's optional `when` trigger list and `source`), then the
//! instructions in Markdown. The older `skill.json` + `prompt.md` pair still loads. They come from three places, later ones replacing earlier ones with the same id:
//! the built-ins embedded in the binary, an optional read-only folder (`--skills-dir`), and lair's
//! own writable folder, where skills created in the UI and installed from a URL live. They are
//! prompts, not executable plugins. A `{{assets}}` slot in the prompt receives the local 3D asset list.

pub mod install;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::generation::{Msg, with_system};
use crate::store::Named;

const BUILTINS: &[(&str, &str)] = &[("3d", include_str!("../../skills/3d/SKILL.md"))];

/// The standard skill file: frontmatter, then the instructions.
pub const SKILL_MD: &str = "SKILL.md";

/// Ids of skills switched off in the UI, kept next to the writable skills.
const DISABLED_FILE: &str = "disabled.json";

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Builtin,
    /// The read-only `--skills-dir` folder.
    Extra,
    Created,
    Installed,
}

#[derive(Clone, Debug, Serialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Trigger phrases as written; matching uses their [`normalize`]d form.
    pub when: Vec<String>,
    pub prompt: String,
    pub origin: Origin,
    /// Where an installed skill came from, so it can be updated.
    pub source: Option<String>,
    pub enabled: bool,
    #[serde(skip)]
    triggers: Vec<String>,
}

/// What a user (or the agent) writes to create or change a skill.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Manifest {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub when: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

pub struct Catalog {
    skills: Vec<Skill>,
    /// The 3D assets a skill's `{{assets}}` lists.
    assets: Vec<String>,
    extra: Option<PathBuf>,
    /// Other agents' skill folders, read in place like `extra` (`lair import claude-code`).
    linked: Vec<PathBuf>,
    /// Writable folder; `None` when skills are turned off.
    own: Option<PathBuf>,
}

impl Catalog {
    /// No skills at all, and none can be added (`--no-skills`).
    pub fn off() -> Self {
        Self { skills: Vec::new(), assets: Vec::new(), extra: None, linked: Vec::new(), own: None }
    }

    pub fn load(extra: Option<PathBuf>, own: PathBuf, assets: Vec<String>) -> Self {
        let mut c = Self { skills: Vec::new(), assets, extra, linked: Vec::new(), own: Some(own) };
        c.reload();
        c
    }

    /// Also reads the skills in `dirs`, below `--skills-dir` and lair's own folder.
    pub fn linked(mut self, dirs: Vec<PathBuf>) -> Self {
        if self.own.is_some() && !dirs.is_empty() {
            self.linked = dirs;
            self.reload();
        }
        self
    }

    fn reload(&mut self) {
        let disabled = self.disabled();
        let mut skills: Vec<Skill> = BUILTINS
            .iter()
            .map(|(id, text)| {
                let (manifest, prompt) = parse_skill_md(text).expect("built-in SKILL.md is valid");
                Skill::parse(id, manifest, &prompt, Origin::Builtin).expect("built-in skills are valid")
            })
            .collect();
        let linked = self.linked.iter().map(|d| (Some(d.as_path()), Origin::Extra));
        let folders = linked.chain([(self.extra.as_deref(), Origin::Extra), (self.own.as_deref(), Origin::Created)]);
        for (dir, origin) in folders {
            for skill in dir.map(|d| load_dir(d, origin)).unwrap_or_default() {
                match skills.iter().position(|s| s.id == skill.id) {
                    Some(i) => skills[i] = skill,
                    None => skills.push(skill),
                }
            }
        }
        for s in &mut skills {
            s.enabled = !disabled.contains(&s.id);
        }
        self.skills = skills;
    }

    pub fn list(&self) -> &[Skill] {
        &self.skills
    }

    /// The skill the last user message asks for, if any, and the messages with its instructions added.
    pub fn apply(&self, msgs: &[Msg]) -> (Option<Named>, Vec<Msg>) {
        let Some(skill) = self.trigger(msgs) else {
            return (None, msgs.to_vec());
        };
        let prompt = skill.prompt.replace("{{assets}}", &assets_section(&self.assets));
        (Some(Named { id: skill.id.clone(), name: skill.name.clone() }), with_system(msgs, prompt.trim_end()))
    }

    fn trigger(&self, msgs: &[Msg]) -> Option<&Skill> {
        let text = normalize(&msgs.iter().rev().find(|m| m.role == "user")?.content);
        self.skills.iter().filter(|s| s.enabled).find(|s| s.triggers.iter().any(|w| contains_word(&text, w)))
    }

    fn own(&self) -> Result<&Path> {
        self.own.as_deref().context("skills are turned off on this server (--no-skills)")
    }

    /// Creates or replaces a skill in the writable folder. A built-in with the same id stays hidden behind it.
    pub fn save(&mut self, id: &str, manifest: &Manifest, prompt: &str) -> Result<Skill> {
        Skill::parse(id, manifest.clone(), prompt, Origin::Created)?;
        let dir = self.own()?.join(id);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(SKILL_MD), to_skill_md(manifest, prompt))?;
        // A legacy pair left beside it would only be stale: SKILL.md wins on load.
        for old in ["skill.json", "prompt.md"] {
            let _ = std::fs::remove_file(dir.join(old));
        }
        self.reload();
        Ok(self.skills.iter().find(|s| s.id == id).cloned().expect("just saved"))
    }

    /// Deletes a created or installed skill; a built-in it was replacing comes back.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        let dir = self.own()?.join(id);
        if !valid_id(id) || !dir.is_dir() {
            bail!("only skills created here or installed can be deleted");
        }
        std::fs::remove_dir_all(dir)?;
        self.reload();
        Ok(())
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        if !self.skills.iter().any(|s| s.id == id) {
            bail!("no skill called {id}");
        }
        let mut disabled = self.disabled();
        if enabled {
            disabled.remove(id);
        } else {
            disabled.insert(id.to_owned());
        }
        std::fs::create_dir_all(self.own()?)?;
        std::fs::write(self.own()?.join(DISABLED_FILE), serde_json::to_string(&disabled)?)?;
        self.reload();
        Ok(())
    }

    fn disabled(&self) -> BTreeSet<String> {
        self.own
            .as_deref()
            .and_then(|d| std::fs::read_to_string(d.join(DISABLED_FILE)).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
}

/// Whether a name is specific enough to trigger on alone: two or more words (`pdf-tools`), or one of
/// at least 6 letters (`pirate`), so names like `code` or `help` don't fire in most chats.
fn specific(name: &str) -> bool {
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.len() >= 2 || words.first().is_some_and(|w| w.chars().count() >= 6)
}

impl Skill {
    fn parse(id: &str, m: Manifest, prompt: &str, origin: Origin) -> Result<Self> {
        if !valid_id(id) {
            bail!("invalid skill id {id:?} (use a-z, 0-9, - or _)");
        }
        let name = m.name.trim().to_owned();
        if name.is_empty() {
            bail!("name must not be empty");
        }
        if prompt.trim().is_empty() {
            bail!("the skill's instructions are empty");
        }
        let mut when: Vec<String> = m.when.iter().map(|w| w.trim().to_owned()).filter(|w| !w.is_empty()).collect();
        if when.is_empty() && specific(&name) {
            // Standard SKILL.md files have no `when`: the skill's own name is the phrase surely about it.
            when.push(name.clone());
            let spaced = name.replace(['-', '_'], " ");
            if spaced != name {
                when.push(spaced);
            }
        } else if when.is_empty() {
            eprintln!("skill {id:?}: its name {name:?} is too generic to trigger on; add a `when` list to use it");
        }
        let mut triggers = Vec::new();
        for w in when.iter().map(|w| normalize(w)) {
            if !triggers.contains(&w) {
                triggers.push(w);
            }
        }
        let origin = if origin == Origin::Created && m.source.is_some() { Origin::Installed } else { origin };
        Ok(Self {
            id: id.to_owned(),
            name,
            description: m.description.trim().to_owned(),
            when,
            prompt: prompt.to_owned(),
            origin,
            source: m.source,
            enabled: true,
            triggers,
        })
    }
}

/// A valid skill id made from any name: lowercase ASCII words joined by hyphens.
pub fn slug(name: &str) -> String {
    let words: String = normalize(name).chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    let id = words.split_whitespace().collect::<Vec<_>>().join("-");
    let id: String = id.chars().take(64).collect();
    let id = id.trim_end_matches('-').to_owned();
    if id.is_empty() { "skill".to_owned() } else { id }
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    chars.next().is_some_and(plain) && id.len() <= 64 && chars.all(|c| plain(c) || c == '-' || c == '_')
}

fn load_dir(dir: &Path, origin: Origin) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut skills: Vec<Skill> = Vec::new();
    for path in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let id = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let parsed = read_skill(&path).and_then(|(manifest, prompt)| Skill::parse(&id, manifest, &prompt, origin));
        match parsed {
            Ok(skill) if skills.iter().any(|s| s.id == skill.id) => {
                eprintln!("skills: skipping {}: another folder is also called {id}", path.display());
            }
            Ok(skill) => skills.push(skill),
            Err(e) => eprintln!("skills: skipping {}: {e:#}", path.display()),
        }
    }
    skills.sort_by(|a, b| a.id.cmp(&b.id));
    skills
}

/// A skill folder's manifest and instructions: `SKILL.md`, or the older `skill.json` + `prompt.md`.
fn read_skill(dir: &Path) -> Result<(Manifest, String)> {
    match std::fs::read_to_string(dir.join(SKILL_MD)) {
        Ok(text) => parse_skill_md(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let manifest = std::fs::read_to_string(dir.join("skill.json"))?;
            let manifest = serde_json::from_str(&manifest).context("invalid skill.json")?;
            Ok((manifest, std::fs::read_to_string(dir.join("prompt.md"))?))
        }
        Err(e) => Err(e.into()),
    }
}

/// Splits a `SKILL.md` into its frontmatter and its Markdown instructions.
// shortcut: reads one-line `key: value` pairs and `when` as a `[..]` or `- item` list, skipping the
// rest of YAML (folded `>` text, nested maps); switch to a YAML crate if real skills need more.
pub fn parse_skill_md(text: &str) -> Result<(Manifest, String)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = text
        .strip_prefix("---")
        .and_then(|r| r.strip_prefix('\n').or_else(|| r.strip_prefix("\r\n")))
        .context("SKILL.md must start with a --- frontmatter block")?;
    let mut m = Manifest::default();
    let (mut used, mut closed, mut in_when) = (0, false, false);
    for line in rest.split_inclusive('\n') {
        used += line.len();
        let l = line.trim_end();
        if l == "---" {
            closed = true;
            break;
        }
        if in_when && let Some(item) = l.trim_start().strip_prefix('-') {
            m.when.push(scalar(item.trim()));
            continue;
        }
        in_when = false;
        // Indented lines belong to fields lair doesn't read (`metadata:` maps and the like).
        if l.starts_with([' ', '\t']) || l.starts_with('#') {
            continue;
        }
        let Some((key, value)) = l.split_once(':') else { continue };
        let value = value.trim();
        match key.trim() {
            "name" => m.name = scalar(value),
            "description" => m.description = scalar(value),
            "source" => m.source = Some(scalar(value)).filter(|s| !s.is_empty()),
            "when" if value.is_empty() => in_when = true,
            "when" => m.when = list(value),
            _ => {}
        }
    }
    if !closed {
        bail!("SKILL.md frontmatter has no closing ---");
    }
    Ok((m, rest[used..].trim_start_matches(['\r', '\n']).to_owned()))
}

/// A YAML scalar as plain text: double quotes are JSON-compatible escapes, single quotes double `'`.
fn scalar(v: &str) -> String {
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        return serde_json::from_str(v).unwrap_or_else(|_| v[1..v.len() - 1].to_owned());
    }
    if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        return v[1..v.len() - 1].replace("''", "'");
    }
    v.to_owned()
}

/// A flow list `[a, "b c"]`, or one bare value as a list of one.
fn list(v: &str) -> Vec<String> {
    let Some(inner) = v.strip_prefix('[').and_then(|v| v.strip_suffix(']')) else {
        return vec![scalar(v)];
    };
    if let Ok(items) = serde_json::from_str(v) {
        return items;
    }
    // Split on commas outside quotes, so `[x, "y, z"]` is two items.
    let (mut items, mut quote, mut start) = (Vec::new(), None, 0);
    for (i, c) in inner.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None, ',') => {
                items.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    items.push(&inner[start..]);
    items.into_iter().map(|i| scalar(i.trim())).filter(|i| !i.is_empty()).collect()
}

/// The `SKILL.md` for a manifest; strings are written JSON-quoted, which YAML reads as double-quoted.
pub fn to_skill_md(m: &Manifest, prompt: &str) -> String {
    let q = |s: &str| serde_json::to_string(s).expect("strings serialize");
    let mut out = format!("---\nname: {}\n", q(&m.name));
    if !m.description.is_empty() {
        let _ = writeln!(out, "description: {}", q(&m.description));
    }
    if !m.when.is_empty() {
        let _ = writeln!(out, "when: {}", serde_json::to_string(&m.when).expect("strings serialize"));
    }
    if let Some(source) = &m.source {
        let _ = writeln!(out, "source: {}", q(source));
    }
    out + "---\n\n" + prompt
}

const LISTED_ASSETS: usize = 40;

fn assets_section(assets: &[String]) -> String {
    if assets.is_empty() {
        return "No local 3D files available: use primitives only.".to_owned();
    }
    let mut out = String::from("Local 3D files available (put the id in the `asset` field):\n");
    for id in assets.iter().take(LISTED_ASSETS) {
        let _ = writeln!(out, "- {id}");
    }
    if assets.len() > LISTED_ASSETS {
        let _ = writeln!(out, "… e mais {}", assets.len() - LISTED_ASSETS);
    }
    out
}

/// Lowercase and remove the accents used by Portuguese triggers.
fn normalize(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'ý' | 'ÿ' => 'y',
            _ => c,
        })
        .collect()
}

/// Is `needle` inside `hay` with a non-alphanumeric character (or nothing) on both sides?
fn contains_word(hay: &str, needle: &str) -> bool {
    hay.match_indices(needle).any(|(a, m)| {
        let before = hay[..a].chars().next_back();
        let after = hay[a + m.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("lair-skills-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn linked_folders_are_read_in_place_below_lairs_own() {
        let (claude, own) = (temp("linked"), temp("linked-own"));
        let skill = |dir: &Path, id: &str, body: &str| {
            std::fs::create_dir_all(dir.join(id)).unwrap();
            std::fs::write(dir.join(id).join(SKILL_MD), format!("---\nname: {id}\n---\n{body}\n")).unwrap();
        };
        skill(&claude, "pdf-tools", "from claude");
        skill(&claude, "shared-one", "from claude");
        skill(&own, "shared-one", "mine");
        let c = Catalog::load(None, own.clone(), vec![]).linked(vec![claude.clone()]);
        let got = |id: &str| c.list().iter().find(|s| s.id == id).map(|s| (s.prompt.trim().to_owned(), s.origin));
        assert_eq!(got("pdf-tools"), Some(("from claude".into(), Origin::Extra)));
        assert_eq!(got("shared-one"), Some(("mine".into(), Origin::Created)));
        assert!(Catalog::off().linked(vec![claude.clone()]).list().is_empty());
        std::fs::remove_dir_all(&claude).unwrap();
        std::fs::remove_dir_all(&own).unwrap();
    }

    fn user(text: &str) -> Vec<Msg> {
        vec![Msg { role: "user".into(), content: text.into(), ..Default::default() }]
    }

    fn triggered(c: &Catalog, text: &str) -> Option<String> {
        c.apply(&user(text)).0.map(|s| s.id)
    }

    fn manifest(name: &str, when: &[&str]) -> Manifest {
        Manifest { name: name.into(), when: when.iter().map(|w| w.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn the_3d_skill_triggers_only_on_explicit_requests() {
        let c = Catalog::load(None, temp("3d"), vec![]);
        assert_eq!(triggered(&c, "mostre um sistema solar em 3D").as_deref(), Some("3d"));
        assert_eq!(triggered(&c, "Desenhe uma molécula em três dimensões").as_deref(), Some("3d"));
        assert_eq!(triggered(&c, "qual o maior planeta?"), None);
        assert_eq!(triggered(&c, "a fórmula da molécula de água"), None);
        assert_eq!(triggered(&c, "rode o modelo 13d2"), None);
    }

    #[test]
    fn apply_adds_the_prompt_with_the_asset_list() {
        let c = Catalog::load(None, temp("apply"), vec!["robot.glb".into()]);
        let msgs = vec![
            Msg { role: "system".into(), content: "base".into(), ..Default::default() },
            Msg { role: "user".into(), content: "uma cena 3d".into(), ..Default::default() },
        ];
        let (_, out) = c.apply(&msgs);
        assert_eq!(out.len(), 2);
        assert!(out[0].content.starts_with("base\n\n"));
        assert!(out[0].content.contains("- robot.glb"));
        assert!(!out[0].content.contains("{{assets}}"));
        let (skill, out) = c.apply(&user("oi"));
        assert!(skill.is_none());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn created_skills_replace_builtins_until_deleted_and_can_be_switched_off() {
        let own = temp("own");
        let mut c = Catalog::load(None, own.clone(), vec![]);
        let pirate = c.save("pirate", &manifest("Pirata", &["pirata"]), "Responda como um pirata.").unwrap();
        assert_eq!(pirate.origin, Origin::Created);
        assert_eq!(triggered(&c, "fale como um pirata").as_deref(), Some("pirate"));

        c.save("3d", &manifest("3D custom", &["cena"]), "Custom.").unwrap();
        assert_eq!(c.apply(&user("uma cena")).0.map(|s| s.name).as_deref(), Some("3D custom"));
        c.remove("3d").unwrap();
        assert_eq!(c.list().iter().find(|s| s.id == "3d").unwrap().origin, Origin::Builtin);
        assert!(c.remove("3d").is_err(), "built-ins cannot be deleted");

        c.set_enabled("pirate", false).unwrap();
        assert_eq!(triggered(&c, "fale como um pirata"), None);
        let reopened = Catalog::load(None, own, vec![]);
        assert!(!reopened.list().iter().find(|s| s.id == "pirate").unwrap().enabled, "the switch survives a restart");
    }

    #[test]
    fn any_name_gives_a_valid_id() {
        assert_eq!(slug("Resumo Rápido!"), "resumo-rapido");
        assert_eq!(slug("  Ação & Reação  "), "acao-reacao");
        assert_eq!(slug("???"), "skill");
        assert!(valid_id(&slug(&"Palavra ".repeat(30))));
    }

    #[test]
    fn bad_skills_are_refused_or_skipped() {
        let own = temp("bad");
        let mut c = Catalog::load(None, own.clone(), vec![]);
        assert!(c.save("Bad Id", &manifest("x", &["x"]), "x").is_err());
        assert!(c.save("Pirate", &manifest("x", &["x"]), "x").is_err(), "folders load lowercased, so ids are too");
        assert!(c.save("empty", &manifest("x", &["x"]), "  ").is_err());
        std::fs::create_dir_all(own.join("broken")).unwrap();
        std::fs::write(own.join("broken/skill.json"), "{not json").unwrap();
        std::fs::write(own.join("broken/prompt.md"), "x").unwrap();
        assert!(Catalog::load(None, own, vec![]).list().iter().all(|s| s.id != "broken"));
        assert!(Catalog::off().save("a", &manifest("A", &["a"]), "x").is_err(), "--no-skills");
    }

    #[test]
    fn skill_md_frontmatter_is_read_and_round_trips() {
        let text = "---\nname: pdf-tools\ndescription: 'Fill PDF forms, it''s quick'\nlicense: MIT\nmetadata:\n  when: nope\nwhen:\n  - pdf\n  - \"formulário\"\n---\n\n# PDF\nUse it.\n";
        let (m, body) = parse_skill_md(text).unwrap();
        assert_eq!((m.name.as_str(), m.description.as_str()), ("pdf-tools", "Fill PDF forms, it's quick"));
        assert_eq!(m.when, ["pdf", "formulário"], "nested keys of other fields are skipped");
        assert_eq!(body, "# PDF\nUse it.\n");
        assert_eq!(parse_skill_md("---\nname: a\nwhen: [x, \"y, z\"]\n---\nb").unwrap().0.when, ["x", "y, z"]);

        let m = Manifest { name: "Pi: \"rata\"".into(), when: vec!["arr".into()], source: Some("u".into()), ..m };
        let (back, body) = parse_skill_md(&to_skill_md(&m, "Arr.")).unwrap();
        assert_eq!((back.name, back.description, back.when, back.source), (m.name, m.description, m.when, m.source));
        assert_eq!(body, "Arr.");

        assert!(parse_skill_md("# no frontmatter").is_err());
        assert!(parse_skill_md("---\nname: a\n").is_err(), "unclosed frontmatter");
    }

    #[test]
    fn skill_md_without_when_triggers_on_its_name_and_legacy_folders_still_load() {
        let own = temp("md");
        std::fs::create_dir_all(own.join("pdf-tools")).unwrap();
        std::fs::write(own.join("pdf-tools/SKILL.md"), "---\nname: pdf-tools\ndescription: d\n---\nUse it.").unwrap();
        std::fs::create_dir_all(own.join("old")).unwrap();
        std::fs::write(own.join("old/skill.json"), r#"{"name": "Old", "when": ["antigo"]}"#).unwrap();
        std::fs::write(own.join("old/prompt.md"), "Old.").unwrap();
        let mut c = Catalog::load(None, own.clone(), vec![]);
        assert_eq!(triggered(&c, "use pdf tools here").as_deref(), Some("pdf-tools"));
        assert_eq!(triggered(&c, "run pdf-tools").as_deref(), Some("pdf-tools"));
        assert_eq!(triggered(&c, "a pdf"), None, "part of the name is not enough");
        assert!(!specific("code") && !specific("help") && specific("pirate") && specific("pdf-tools"));
        assert_eq!(triggered(&c, "o jeito antigo").as_deref(), Some("old"));

        c.save("old", &manifest("Old", &["antigo"]), "New.").unwrap();
        assert!(own.join("old/SKILL.md").is_file() && !own.join("old/skill.json").exists(), "saving writes SKILL.md");
        assert_eq!(c.list().iter().find(|s| s.id == "old").unwrap().prompt, "New.");
    }
}
