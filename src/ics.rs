//! iCalendar files (RFC 5545): read into a tree and written back with
//! everything in them, also what this app does not understand.

#[derive(Clone, Debug, PartialEq)]
pub struct Prop {
    pub name: String,
    pub params: Vec<(String, String)>,
    /// as in the file, escapes included
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Component {
    pub name: String,
    pub props: Vec<Prop>,
    pub children: Vec<Component>,
}

impl Prop {
    pub fn new(name: &str, value: impl Into<String>) -> Prop {
        Prop { name: name.into(), params: Vec::new(), value: value.into() }
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn parse(line: &str) -> Option<Prop> {
        // the first colon outside quotes ends the name and parameters
        let mut quoted = false;
        let mut cuts = Vec::new();
        let mut colon = None;
        for (i, c) in line.char_indices() {
            match c {
                '"' => quoted = !quoted,
                ';' if !quoted => cuts.push(i),
                ':' if !quoted => {
                    colon = Some(i);
                    break;
                }
                _ => {}
            }
        }
        let colon = colon?;
        cuts.push(colon);
        let name = line[..cuts[0]].to_uppercase();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return None;
        }
        let params = cuts.windows(2).filter_map(|w| line[w[0] + 1..w[1]].split_once('=')).map(|(k, v)| (k.to_uppercase(), v.trim_matches('"').to_string())).collect();
        Some(Prop { name, params, value: line[colon + 1..].to_string() })
    }

    fn write(&self, out: &mut String) {
        let mut line = self.name.clone();
        for (k, v) in &self.params {
            let quote = if v.contains([':', ';', ',']) { "\"" } else { "" };
            line += &format!(";{k}={quote}{v}{quote}");
        }
        line.push(':');
        // a line break here would start a property of its own
        line.extend(self.value.chars().filter(|c| !matches!(c, '\r' | '\n')));
        // at most 75 bytes; what follows starts with a space
        let mut room = 75;
        for c in line.chars() {
            if c.len_utf8() > room {
                out.push_str("\r\n ");
                room = 74;
            }
            room -= c.len_utf8();
            out.push(c);
        }
        out.push_str("\r\n");
    }
}

impl Component {
    pub fn new(name: &str) -> Component {
        Component { name: name.into(), ..Default::default() }
    }

    pub fn prop(&self, name: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.name == name)
    }

    /// The text of a property, escapes resolved.
    pub fn text(&self, name: &str) -> String {
        self.prop(name).map(|p| unescape(&p.value)).unwrap_or_default()
    }

    /// Replace a property, or take it out.
    pub fn set(&mut self, name: &str, prop: Option<Prop>) {
        let at = self.props.iter().position(|p| p.name == name);
        self.props.retain(|p| p.name != name);
        if let Some(p) = prop {
            self.props.insert(at.unwrap_or(self.props.len()).min(self.props.len()), p);
        }
    }

    pub fn set_text(&mut self, name: &str, text: &str) {
        self.set(name, (!text.is_empty()).then(|| Prop::new(name, escape(text))));
    }

    pub fn write(&self, out: &mut String) {
        Prop::new("BEGIN", &self.name).write(out);
        self.props.iter().for_each(|p| p.write(out));
        self.children.iter().for_each(|c| c.write(out));
        Prop::new("END", &self.name).write(out);
    }
}

/// The VCALENDARs of a file, as one when there are more.
pub fn parse(text: &str) -> Result<Component, String> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut lines: Vec<String> = Vec::new();
    for l in text.split('\n') {
        match (l.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => lines.push(l.to_string()),
        }
    }
    let mut stack: Vec<Component> = Vec::new();
    let mut calendar: Option<Component> = None;
    for l in lines.iter().filter(|l| !l.trim().is_empty()) {
        // a broken line costs itself, not the file
        let Some(p) = Prop::parse(l) else { continue };
        match (p.name.as_str(), stack.last_mut()) {
            ("BEGIN", _) => {
                if stack.len() > 16 {
                    return Err("This is not a calendar file".into());
                }
                stack.push(Component::new(&p.value.trim().to_uppercase()));
            }
            ("END", _) => {
                let Some(c) = stack.pop() else { return Err("This calendar file is damaged".into()) };
                match stack.last_mut() {
                    Some(parent) => parent.children.push(c),
                    None if c.name != "VCALENDAR" => {}
                    None => match &mut calendar {
                        Some(all) => all.children.extend(c.children),
                        None => calendar = Some(c),
                    },
                }
            }
            (_, Some(c)) => c.props.push(p),
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("This calendar file is cut off".into());
    }
    calendar.ok_or_else(|| "This is not a calendar file".into())
}

pub fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace(';', r"\;").replace(',', "\\,").replace('\r', "").replace('\n', "\\n")
}

pub fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(c) => out.push(c),
                None => {}
            },
            (c, _) => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-ODD;X-P=\"a:b;c\":d:e\r\nBEGIN:VEVENT\r\nSUMMARY:Lunch\\, with\r\n  Ann\\nand Bob\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn reads_and_writes() {
        let c = parse(FILE).unwrap();
        assert_eq!(c.prop("X-ODD").unwrap().param("X-P"), Some("a:b;c"));
        assert_eq!(c.children[0].text("SUMMARY"), "Lunch, with Ann\nand Bob");
        assert_eq!(c.children[0].children[0].name, "VALARM");
        let mut out = String::new();
        c.write(&mut out);
        assert_eq!(parse(&out).unwrap(), c);
    }

    #[test]
    fn long_lines_fold() {
        let mut c = Component::new("VCALENDAR");
        let text = "é☕; ".repeat(60) + "\nend\\";
        c.set_text("X-TEXT", &text);
        let mut out = String::new();
        c.write(&mut out);
        assert!(out.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(parse(&out).unwrap().text("X-TEXT"), text);
    }

    #[test]
    fn setting() {
        let mut c = parse(FILE).unwrap();
        c.set("VERSION", Some(Prop::new("VERSION", "3")));
        assert_eq!(c.props[0].value, "3");
        c.set_text("X-ODD", "");
        assert_eq!(c.props.len(), 1);
    }

    #[test]
    fn rubbish() {
        assert!(parse("hello").is_err());
        assert!(parse("BEGIN:VCALENDAR\nBEGIN:VEVENT\nEND:VEVENT").is_err());
        assert!(parse("END:VCALENDAR").is_err());
        assert!(parse(&"BEGIN:X\n".repeat(100_000)).is_err());
        assert!(parse("BEGIN:VCALENDAR\nno colon\nEND:VCALENDAR").is_ok());
    }
}
