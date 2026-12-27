//! Routines: a request that worked, saved as steps with inputs, and run again without the model.
//! "Book a trip to Lisbon" becomes `Book a trip to {city}`, and "book a trip to Porto" replays it.
//! Steps name what they press, never where it is. When one doesn't fit the screen any more the
//! screen agent takes over from there, and if it finishes, the routine learns the new steps.
//! Kept in `<state>/routines.json`, which you can read and edit.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::commands::{by_position, parse_line, step_line, Cmd};
use super::memory::words;
use crate::platform::state_dir;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Input {
    pub name: String,
    /// What it was when the routine was saved: used when it's run by its name alone.
    pub example: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Routine {
    pub name: String,
    /// What you say to run it, with its inputs in braces.
    pub says: String,
    pub steps: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<Input>,
    #[serde(default)]
    pub runs: u32,
    #[serde(default)]
    pub last_ms: u64,
}

/// Requests that want an answer read from the screen: replaying the clicks alone would lose it.
pub fn wants_answer(request: &str) -> bool {
    const ASK: &[&str] = &[
        "what", "whats", "who", "when", "where", "which", "how", "why", "is", "are", "does", "find", "compare", "tell", "summarize",
        "summarise", "read", "check", "cheapest", "best", "list", "count", "latest", "show",
    ];
    words(request).iter().any(|w| ASK.contains(&w.as_str()))
}

fn slug(s: &str) -> String {
    let w = words(s);
    w[..w.len().min(3)].join("_")
}

fn encode(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join("+")
}

/// Where `value` stands in `text` as whole words, whatever the case.
fn whole_word(text: &str, value: &str) -> Option<std::ops::Range<usize>> {
    // Lowercasing can change lengths outside ASCII, so compare in place.
    let at = text.char_indices().map(|(i, _)| i).find(|&i| {
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        let Some(piece) = text.get(i..i + value.len()) else { return false };
        piece.to_lowercase() == value.to_lowercase() && edge(text[..i].chars().next_back()) && edge(text[i + value.len()..].chars().next())
    })?;
    Some(at..at + value.len())
}

impl Routine {
    /// Turn a request that worked and its steps into a routine.
    pub fn learn(name: &str, request: &str, steps: &[String]) -> Result<Self> {
        let request = request.trim().trim_end_matches(['.', '!', '?']);
        let mut says = request.replace(['{', '}'], "");
        let mut inputs: Vec<Input> = Vec::new();
        let mut cmds: Vec<(Cmd, bool)> = Vec::new();
        let mut cut = false;
        for s in steps {
            if by_position(s) {
                cut = true; // from here on the agent has to look
                break;
            }
            match parse_line(s) {
                Some((Cmd::Note(_) | Cmd::Done(_) | Cmd::See, _)) => {}
                Some((Cmd::Look(_), _)) => {
                    cut = true;
                    break;
                }
                Some(c) => cmds.push(c),
                None => {}
            }
        }
        if cmds.is_empty() {
            bail!("its steps only point at places on the screen, so there is nothing to save");
        }
        for (c, _) in &mut cmds {
            let (label, value) = match c {
                Cmd::Fill { name, text, .. } => (slug(name), text),
                Cmd::Type(t) => ("text".into(), t),
                Cmd::Search(q) => ("words".into(), q),
                Cmd::Tap { role, name, .. } if matches!(role.as_str(), "option" | "radio" | "item") => ("choice".into(), name),
                _ => continue,
            };
            if let Some(i) = inputs.iter().find(|i| i.example.eq_ignore_ascii_case(value)) {
                *value = format!("{{{}}}", i.name);
                continue;
            }
            let Some(at) = whole_word(&says, value).filter(|_| value.trim().len() >= 2) else { continue };
            let mut after = says.clone();
            let base = if label.is_empty() { "text".into() } else { label };
            let n = inputs.iter().filter(|i| i.name.starts_with(&base)).count();
            let slot = if n == 0 { base } else { format!("{base}_{}", n + 1) };
            after.replace_range(at, &format!("{{{slot}}}"));
            // Something fixed has to be left to recognise it by.
            if after.split_whitespace().all(|w| w.starts_with('{')) {
                continue;
            }
            says = after;
            inputs.push(Input { name: slot.clone(), example: value.clone() });
            *value = format!("{{{slot}}}");
        }
        for (c, _) in &mut cmds {
            if let Cmd::Open(url) = c {
                for i in &inputs {
                    let e = encode(&i.example);
                    if let Some(at) = url.to_lowercase().find(&e.to_lowercase()).filter(|_| url.starts_with("http") && url.is_ascii()) {
                        url.replace_range(at..at + e.len(), &format!("{{{}+}}", i.name));
                    }
                }
            }
        }
        let mut steps: Vec<String> = cmds.iter().map(|(c, risky)| super::commands::stored(c, *risky)).collect();
        if cut || wants_answer(request) {
            steps.push(step_line(&Cmd::Look(says.clone())));
        }
        let name = if name.trim().is_empty() { request } else { name.trim() };
        Ok(Self { name: name.into(), says, steps, inputs, runs: 0, last_ms: 0 })
    }

    /// Does what they said run this? Then each input's value, in their words.
    pub fn matches(&self, said: &str) -> Option<Vec<(String, String)>> {
        let clean = |s: &str| s.trim().trim_end_matches(['.', '!', '?']).to_string();
        if words(&self.name) == words(said) {
            return Some(self.inputs.iter().map(|i| (i.name.clone(), i.example.clone())).collect());
        }
        let said = clean(said);
        let heard: Vec<&str> = said.split_whitespace().collect();
        let pattern: Vec<&str> = self.says.split_whitespace().collect();
        let mut got = Vec::new();
        self.fit(&pattern, &heard, &mut got).then_some(got)
    }

    fn fit(&self, pattern: &[&str], heard: &[&str], got: &mut Vec<(String, String)>) -> bool {
        let Some((&p, rest)) = pattern.split_first() else { return heard.is_empty() };
        let slot = p.strip_prefix('{').and_then(|p| p.split_once('}')).map(|(n, _)| n);
        let Some(slot) = slot else {
            return heard.split_first().is_some_and(|(h, more)| words(h) == words(p) && self.fit(rest, more, got));
        };
        let example = self.inputs.iter().find(|i| i.name == slot).map_or("", |i| &i.example);
        // A value is about as long as the example: "Lisbon and then email Sam" is another request.
        let most = (example.split_whitespace().count() + 3).min(heard.len());
        for n in 1..=most {
            let value = heard[..n].join(" ");
            let joins = |s: &str| words(s).iter().any(|w| w == "and" || w == "then");
            if joins(&value) && !joins(example) {
                break;
            }
            got.push((slot.into(), value.trim_matches([',', '"']).replace('"', "'")));
            if self.fit(rest, &heard[n..], got) {
                return true;
            }
            got.pop();
        }
        false
    }

    /// The steps with their inputs filled in.
    pub fn steps_with(&self, values: &[(String, String)]) -> Vec<String> {
        self.steps.iter().map(|s| fill_in(s, values)).collect()
    }

    /// What to say to run it with these inputs (its example ones where none is given).
    pub fn phrase(&self, given: &Value) -> String {
        let values: Vec<(String, String)> =
            self.inputs.iter().map(|i| (i.name.clone(), given[&i.name].as_str().filter(|v| !v.trim().is_empty()).unwrap_or(&i.example).to_string())).collect();
        fill_in(&self.says, &values)
    }
}

/// One pass over the braces, so a value that itself has braces in it is left as it is.
fn fill_in(s: &str, values: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, more)) = rest.split_once('{') {
        out += before;
        let Some((slot, after)) = more.split_once('}') else {
            return out + "{" + more;
        };
        let (name, url) = slot.strip_suffix('+').map_or((slot, false), |n| (n, true));
        match values.iter().find(|(n, _)| n == name) {
            Some((_, v)) if url => out += super::instant::google_url(v).split_once("q=").map_or("", |(_, q)| q),
            Some((_, v)) => out += v,
            None => out += &format!("{{{slot}}}"),
        }
        rest = after;
    }
    out + rest
}

pub fn path() -> std::path::PathBuf {
    state_dir().join("routines.json")
}

pub fn load() -> Vec<Routine> {
    std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Change the saved routines, one change at a time, and tell the window.
pub fn change<R>(f: impl FnOnce(&mut Vec<Routine>) -> Result<R>) -> Result<R> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // A file someone broke while editing must not be wiped by the next save.
    let mut all = match std::fs::read_to_string(path()) {
        Ok(s) if !s.trim().is_empty() => serde_json::from_str(&s).with_context(|| format!("{} isn't valid JSON; fix or remove it", path().display()))?,
        _ => Vec::new(),
    };
    let r = f(&mut all)?;
    std::fs::create_dir_all(state_dir())?;
    let tmp = path().with_extension("json.new");
    std::fs::write(&tmp, serde_json::to_string_pretty(&all)?)?;
    std::fs::rename(&tmp, path())?;
    crate::app::bridge::ui_send(event(&all));
    Ok(r)
}

pub fn event(all: &[Routine]) -> Value {
    json!({"event": "routines", "routines": all})
}

/// Save it, replacing the one with the same name or the same words.
pub fn save(r: Routine) -> Result<()> {
    change(|all| {
        all.retain(|o| words(&o.name) != words(&r.name) && words(&o.says) != words(&r.says));
        all.push(r);
        Ok(())
    })
}

pub fn delete(name: &str) -> Result<bool> {
    change(|all| {
        let n = all.len();
        all.retain(|r| r.name != name);
        Ok(all.len() < n)
    })
}

/// The routine this runs, if any, and its inputs' values.
pub fn find(said: &str) -> Option<(Routine, Vec<(String, String)>)> {
    load().into_iter().find_map(|r| r.matches(said).map(|v| (r, v)))
}

/// "save this" / "save that as morning mail": the name, empty when they gave none.
pub fn save_request(said: &str) -> Option<String> {
    let s = said.trim().trim_end_matches(['.', '!', '?']);
    let l = s.to_lowercase();
    let l = l.strip_prefix("please ").unwrap_or(&l);
    let tail = ["save this routine", "save that routine", "save this", "save that", "remember this", "remember how to do that", "remember how to do this"].iter().find_map(|p| l.strip_prefix(p))?;
    if tail.is_empty() {
        return Some(String::new());
    }
    let name = tail.strip_prefix(" as a routine called ").or_else(|| tail.strip_prefix(" as a routine named ")).or_else(|| tail.strip_prefix(" as "))?;
    if matches!(name, "a routine" | "routine") {
        return Some(String::new());
    }
    // "Save this as report.pdf" is about a file, not about us.
    (!name.contains('.') && !name.contains(" pdf")).then(|| s[s.len().saturating_sub(name.len())..].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trip() -> Routine {
        let steps = ["open \"https://trips.example/s?to=New+York\"", "note \"cheap\"", "fill field \"City\" = \"New York\"", "tap option \"Business\"", "tap button \"Find trips\" RISKY"];
        Routine::learn("", "Book a Business trip to New York.", &steps.map(String::from)).unwrap()
    }

    #[test]
    fn learns_inputs_and_replays_with_new_ones() {
        let r = trip();
        assert_eq!(r.says, "Book a {choice} trip to {city}");
        let v = r.matches("book a economy trip to San Jose").unwrap();
        assert_eq!(
            r.steps_with(&v),
            ["open \"https://trips.example/s?to=San+Jose\"", "fill field \"City\" = \"San Jose\"", "tap option \"economy\"", "tap button \"Find trips\" RISKY"]
        );
        assert!(r.steps_with(&v).iter().all(|s| parse_line(s).is_some()));
        assert_eq!(r.phrase(&json!({"city": "Rome"})), "Book a Business trip to Rome");
    }

    #[test]
    fn other_requests_do_not_match() {
        let r = trip();
        for said in ["book a trip", "cancel a Business trip to New York", "book a Business trip to Rome and then email Sam", "book a Business trip to"] {
            assert_eq!(r.matches(said), None, "{said}");
        }
    }

    #[test]
    fn positions_and_answers_go_back_to_the_agent() {
        let r = Routine::learn("prices", "find flights to Rome", &["fill field \"To\" = \"Rome\"", "click 10 20 \"Go\"", "press enter"].map(String::from)).unwrap();
        assert_eq!(r.steps, ["fill field \"To\" = \"{to}\"", "look \"find flights to {to}\""]);
        assert!(Routine::learn("", "press go", &["click 1 2 \"Go\"".to_string()]).is_err());
        let r = Routine::learn("", "what is the weather in Oslo", &["search \"weather in Oslo\"".to_string()]).unwrap();
        assert!(r.steps.last().unwrap().starts_with("look "), "{:?}", r.steps);
    }

    #[test]
    fn a_value_cannot_add_steps_or_inputs() {
        let r = Routine::learn("", "search shop for red shoes", &["type \"red shoes\"".to_string()]).unwrap();
        let v = r.matches("search shop for \"{text}\"").unwrap();
        assert_eq!(r.steps_with(&v), ["type \"{text}\""]);
    }

    #[test]
    fn save_phrases() {
        assert_eq!(save_request("Save this."), Some(String::new()));
        assert_eq!(save_request("save that as Morning Mail"), Some("Morning Mail".into()));
        assert_eq!(save_request("Save this as a routine called Trip"), Some("Trip".into()));
        assert_eq!(save_request("save this as report.pdf"), None);
        assert_eq!(save_request("save this file"), None);
    }
}
