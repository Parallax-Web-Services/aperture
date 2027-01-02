//! Read one existing static site directly. The two grammars share the site
//! sandbox, but never evaluate directives from the other dialect.
use std::error::Error;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Site {
    pub root: PathBuf,
    pub port: Option<u16>,
    pub dialect: &'static str,
    pub line: usize,
}

pub fn read(path: &Path) -> Result<Option<Site>> {
    let bytes = crate::balancer::read_settings_file(path, 64 * 1024, "site configuration")
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| format!("{}: expected UTF-8 configuration", path.display()))?;
    if text.trim_start().starts_with(['{', '[']) {
        return Ok(None); // Keep the native pool reader and its reload lifecycle.
    }
    let first = text
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty() && !s.starts_with('#'))
        .ok_or_else(|| format!("{}:1: empty site configuration", path.display()))?;
    let nginx = matches!(
        first.split([' ', '\t', '{']).next(),
        Some("http" | "events" | "server")
    ) || first.ends_with([';', '{']);
    let dialect = if nginx { "Nginx" } else { "Apache" };
    let mut profile = Profile {
        path,
        dialect,
        root: None,
        port: None,
        index: false,
        name: false,
    };
    if nginx {
        profile.nginx(text)?;
    } else {
        profile.apache(text)?;
    }
    let (root, line) = profile.root.ok_or_else(|| {
        profile.error(
            1,
            if nginx {
                "missing root in server"
            } else {
                "missing DocumentRoot"
            },
        )
    })?;
    if !root.join("index.html").is_file() {
        return Err(profile.error(line, "the static document root needs an index.html file"));
    }
    if !nginx && root.join(".htaccess").symlink_metadata().is_ok() {
        return Err(profile.error(line, "this static profile cannot evaluate .htaccess"));
    }
    Ok(Some(Site {
        root: root.into(),
        port: profile.port,
        dialect,
        line,
    }))
}

struct Profile<'a> {
    path: &'a Path,
    dialect: &'static str,
    root: Option<(&'a Path, usize)>,
    port: Option<u16>,
    index: bool,
    name: bool,
}

impl<'a> Profile<'a> {
    fn error(&self, line: usize, message: &str) -> Box<dyn Error> {
        format!(
            "{}:{line}: {}: {message}",
            self.path.display(),
            self.dialect
        )
        .into()
    }

    fn unsupported(&self, line: usize, context: &str, directive: &str) -> Box<dyn Error> {
        self.error(line, &format!(
            "unsupported or misplaced '{directive}' in {context}. Only one local static site is supported."
        ))
    }

    fn set_root(&mut self, line: usize, value: &'a str) -> Result<()> {
        let root = Path::new(value);
        if !root.is_absolute()
            || root.parent().is_none()
            || value.contains('$')
            || value.split('/').any(|s| s == "..")
        {
            return Err(self.error(line, "choose an absolute, literal document root below /"));
        }
        if self.root.replace((root, line)).is_some() {
            return Err(self.error(line, "multiple document roots are unsupported"));
        }
        Ok(())
    }

    fn set_port(&mut self, line: usize, address: &str) -> Result<()> {
        let value = match address.split_once(':') {
            Some(("127.0.0.1" | "*" | "0.0.0.0", port)) => port,
            None => address,
            _ => return Err(self.error(line, "expected a wildcard or loopback IPv4 listener")),
        };
        let Some(port) = value
            .parse::<u16>()
            .ok()
            .filter(|&n| n > 0 && !value.starts_with('+'))
        else {
            return Err(self.error(line, "expected a port between 1 and 65535"));
        };
        if self
            .port
            .replace(port)
            .is_some_and(|previous| previous != port)
        {
            return Err(self.error(line, "Listen and VirtualHost must use the same port"));
        }
        Ok(())
    }

    // A single server is its listener's default. Regexes, wildcard names
    // and variables have additional semantics outside this profile.
    fn set_name(&mut self, line: usize, name: &str) -> Result<()> {
        if self.name
            || name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(self.error(line, "expected one literal server name"));
        }
        self.name = true;
        Ok(())
    }

    fn set_index(&mut self, line: usize, index: &str) -> Result<()> {
        if self.index || index != "index.html" {
            return Err(self.error(
                line,
                "only a single index.html directory index is supported",
            ));
        }
        self.index = true;
        Ok(())
    }

    // Only standalone literal words and matching quotes are supported.
    // Reject ambiguous input rather than silently reinterpreting a path.
    fn word(&self, line: usize, input: &mut &'a str, nginx: bool) -> Result<&'a str> {
        let delimiter = |c: char| matches!(c, ' ' | '\t') || (nginx && "{};".contains(c));
        let word = if input.starts_with(['"', '\'']) {
            let (quote, rest) = input.split_at(1);
            let (value, tail) = rest
                .split_once(quote)
                .ok_or_else(|| self.error(line, "unterminated quote"))?;
            if !tail.is_empty() && !tail.starts_with(delimiter) {
                return Err(self.error(line, "expected a delimiter after the quoted word"));
            }
            *input = tail;
            value
        } else {
            let (value, tail) = input.split_at(input.find(delimiter).unwrap_or(input.len()));
            if value.contains(['"', '\'', '#']) {
                return Err(self.error(line, "unexpected quote or # inside a word"));
            }
            *input = tail;
            value
        };
        if word.is_empty() || word.contains('\\') || word.contains(char::is_control) {
            return Err(self.error(line, "empty, escaped or control characters are unsupported"));
        }
        Ok(word)
    }

    fn nginx(&mut self, text: &'a str) -> Result<()> {
        let mut stack = Vec::new();
        let (mut events, mut http, mut server, mut location) = (false, false, false, false);
        let (mut args, mut start) = (Vec::new(), 1);
        let (mut tries, mut autoindex) = (false, false);
        for (number, source) in text.lines().enumerate() {
            let line = number + 1;
            let mut rest = source;
            loop {
                rest = rest.trim_start_matches([' ', '\t']);
                if rest.is_empty() || rest.starts_with('#') {
                    break;
                }
                if args.is_empty() {
                    start = line;
                }
                if !rest.starts_with(['{', '}', ';']) {
                    args.push(self.word(line, &mut rest, true)?);
                    continue;
                }
                let (end, tail) = rest.split_at(1);
                rest = tail;
                let context = stack.last().copied().unwrap_or("main");
                match (context, args.as_slice(), end) {
                    (_, [], "}") if !stack.is_empty() => {
                        stack.pop();
                    }
                    ("main", ["events"], "{") if !events && !server => {
                        events = true;
                        stack.push("events");
                    }
                    ("main", ["http"], "{") if !http && !server => {
                        http = true;
                        stack.push("http");
                    }
                    ("http", ["server"], "{") | ("main", ["server"], "{")
                        if !server && (context == "http" || (!events && !http)) =>
                    {
                        server = true;
                        stack.push("server");
                    }
                    ("server", ["location", "/"], "{") if !location => {
                        location = true;
                        stack.push("location");
                    }
                    (
                        "server",
                        ["listen", address] | ["listen", address, "default_server"],
                        ";",
                    ) if self.port.is_none() => self.set_port(start, address)?,
                    ("server", ["server_name", name], ";") => self.set_name(start, name)?,
                    ("server" | "location", ["root", path], ";") => self.set_root(start, path)?,
                    ("server" | "location", ["index", index], ";") => {
                        self.set_index(start, index)?
                    }
                    ("server" | "location", ["autoindex", "off"], ";") if !autoindex => {
                        autoindex = true
                    }
                    ("location", ["try_files", "$uri", "$uri/", "=404"], ";") if !tries => {
                        tries = true
                    }
                    _ => {
                        return Err(self.unsupported(start, context, args.first().unwrap_or(&end)));
                    }
                }
                args.clear();
            }
        }
        if !args.is_empty() || !stack.is_empty() {
            return Err(self.error(start, "incomplete directive or unclosed block"));
        }
        Ok(())
    }

    fn apache(&mut self, text: &'a str) -> Result<()> {
        let (mut listen, mut virtual_host, mut in_host) = (false, false, false);
        let (mut directory, mut in_dir) = (None, false);
        let (mut options, mut overrides, mut access) = (false, false, false);
        for (number, source) in text.lines().enumerate() {
            let line = number + 1;
            let mut rest = source.trim_matches([' ', '\t']);
            if rest.is_empty() || rest.starts_with('#') {
                continue;
            }
            let section = rest.starts_with('<');
            if section {
                rest = rest
                    .strip_suffix('>')
                    .ok_or_else(|| self.error(line, "missing >"))?
                    .trim_end();
            }
            let directive = self.word(line, &mut rest, false)?;
            let mut args = Vec::new();
            while !rest.is_empty() {
                rest = rest.trim_start_matches([' ', '\t']);
                args.push(self.word(line, &mut rest, false)?);
            }
            let key = directive.to_ascii_lowercase();
            let context = if in_dir {
                "Directory"
            } else if in_host {
                "VirtualHost"
            } else {
                "main"
            };
            let site = !in_dir && (!virtual_host || in_host);
            match (key.as_str(), args.as_slice()) {
                ("<virtualhost", [address])
                    if !virtual_host && !in_dir && self.root.is_none() && directory.is_none() =>
                {
                    self.set_port(line, address)?;
                    virtual_host = true;
                    in_host = true;
                }
                ("</virtualhost", []) if in_host && !in_dir => in_host = false,
                ("<directory", [path]) if site && directory.is_none() => {
                    if path.contains(['*', '?', '[', '$']) {
                        return Err(
                            self.error(line, "expected a literal Directory matching DocumentRoot")
                        );
                    }
                    directory = Some((Path::new(*path), line));
                    in_dir = true;
                }
                ("</directory", []) if in_dir => in_dir = false,
                ("listen", [address]) if !listen && !in_host && !in_dir => {
                    self.set_port(line, address)?;
                    listen = true;
                }
                ("documentroot", [path]) if site => self.set_root(line, path)?,
                ("servername", [name]) if site => self.set_name(line, name)?,
                ("directoryindex", [index]) if site || in_dir => self.set_index(line, index)?,
                ("options", [value])
                    if in_dir
                        && !options
                        && (value.eq_ignore_ascii_case("none")
                            || value.eq_ignore_ascii_case("-indexes")) =>
                {
                    options = true
                }
                ("allowoverride", [value])
                    if in_dir && !overrides && value.eq_ignore_ascii_case("none") =>
                {
                    overrides = true
                }
                ("require", ["all", "granted"]) if in_dir && !access => access = true,
                _ => return Err(self.unsupported(line, context, directive)),
            }
        }
        if in_host || in_dir {
            return Err(self.error(text.lines().count(), "unclosed Apache section"));
        }
        if let Some((path, line)) = directory
            && self.root.is_none_or(|(root, _)| path != root)
        {
            return Err(self.error(line, "Directory must match DocumentRoot"));
        }
        Ok(())
    }
}
