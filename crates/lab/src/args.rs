//! Command line parsing: `--name value` options, `--flag`s and positionals.
//!
//! Unknown options are errors. A misspelt `--elo1` that is silently ignored
//! costs a day of computing.

use std::str::FromStr;

#[derive(Debug)]
pub struct Args {
    options: Vec<(String, Option<String>)>,
    positional: Vec<String>,
    used: Vec<bool>,
}

impl Args {
    /// `flags` are the option names that take no value.
    pub fn parse(words: impl IntoIterator<Item = String>, flags: &[&str]) -> Result<Args, String> {
        let mut options = Vec::new();
        let mut positional = Vec::new();
        let mut words = words.into_iter();
        while let Some(word) = words.next() {
            let Some(name) = word.strip_prefix("--") else {
                positional.push(word);
                continue;
            };
            if let Some((name, value)) = name.split_once('=') {
                // `--pin=no` must not mean `--pin`.
                if flags.contains(&name) {
                    return Err(format!("--{name} takes no value"));
                }
                options.push((name.to_string(), Some(value.to_string())));
            } else if flags.contains(&name) {
                options.push((name.to_string(), None));
            } else {
                let value = words
                    .next()
                    // A forgotten value must not swallow the option behind it.
                    .filter(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("--{name} needs a value"))?;
                options.push((name.to_string(), Some(value)));
            }
        }
        let used = vec![false; options.len()];
        Ok(Args {
            options,
            positional,
            used,
        })
    }

    pub fn flag(&mut self, name: &str) -> bool {
        let mut found = false;
        for (i, (n, _)) in self.options.iter().enumerate() {
            if n == name {
                self.used[i] = true;
                found = true;
            }
        }
        found
    }

    /// All values of an option that may be repeated.
    pub fn all(&mut self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (i, (n, v)) in self.options.iter().enumerate() {
            if n == name {
                self.used[i] = true;
                out.extend(v.clone());
            }
        }
        out
    }

    /// The last value of an option.
    pub fn text(&mut self, name: &str) -> Option<String> {
        self.all(name).pop()
    }

    pub fn required(&mut self, name: &str) -> Result<String, String> {
        self.text(name)
            .ok_or_else(|| format!("--{name} is required"))
    }

    pub fn get<T: FromStr>(&mut self, name: &str) -> Result<Option<T>, String> {
        match self.text(name) {
            None => Ok(None),
            Some(v) => v
                .parse()
                .map(Some)
                .map_err(|_| format!("--{name}: cannot understand {v:?}")),
        }
    }

    pub fn or<T: FromStr>(&mut self, name: &str, default: T) -> Result<T, String> {
        Ok(self.get(name)?.unwrap_or(default))
    }

    pub fn positional(&mut self) -> Vec<String> {
        std::mem::take(&mut self.positional)
    }

    /// Reports anything that nobody asked for.
    pub fn finish(self) -> Result<(), String> {
        if let Some(i) = self.used.iter().position(|u| !u) {
            return Err(format!("unknown option --{}", self.options[i].0));
        }
        match self.positional.first() {
            Some(word) => Err(format!("unexpected argument {word:?}")),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Args {
        Args::parse(text.split_whitespace().map(String::from), &["pin"]).unwrap()
    }

    #[test]
    fn options_flags_and_positionals() {
        let mut a = args("run --elo0 -5 --elo1=2.5 --pin --option a --option b x");
        assert_eq!(a.or("elo0", 0.0), Ok(-5.0));
        assert_eq!(a.get::<f64>("elo1"), Ok(Some(2.5)));
        assert!(a.flag("pin") && !a.flag("other"));
        assert_eq!(a.all("option"), ["a", "b"]);
        assert_eq!(a.positional(), ["run", "x"]);
        assert!(a.finish().is_ok());
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(Args::parse(["--elo0".to_string()], &[]).is_err());
        for bad in ["--elo0 --pin", "--pin=no", "--pin="] {
            let words = bad.split_whitespace().map(String::from);
            assert!(Args::parse(words, &["pin"]).is_err(), "{bad}");
        }
        let mut a = args("--elo0 five --typo 3");
        assert!(a.get::<f64>("elo0").is_err());
        assert_eq!(a.finish(), Err("unknown option --typo".into()));
        assert!(args("stray").finish().is_err());
        assert!(args("").required("base").is_err());
    }
}
