use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
};

const PREFIXES: &[&str] = &[
    "pci:",
    "usb:",
    "virtio:",
    "of:",
    "acpi",
    "platform:",
    "scsi:",
    "mdio:",
    "vmbus:",
    "hid:",
    "input:",
    "amba:",
    "auxiliary:",
    "cpu:",
    "rpmsg:",
];

pub struct ModulesDb {
    // Index corresponds to PREFIXES array, last element is "other"
    patterns: [Vec<(String, String)>; 16],
}

impl ModulesDb {
    pub fn from_aliases(content: &str) -> Self {
        let mut patterns: [Vec<(String, String)>; 16] = Default::default();

        content
            .lines()
            .filter_map(|line| line.strip_prefix("alias "))
            .filter_map(|rest| rest.split_once(' '))
            .map(|(pattern, module)| (pattern.trim().to_string(), module.trim().to_string()))
            .for_each(|entry| {
                let idx = PREFIXES
                    .iter()
                    .enumerate()
                    .find(|(_, prefix)| entry.0.starts_with(*prefix))
                    .map(|(idx, _)| idx)
                    .unwrap_or(15); // 15 is "other"
                patterns[idx].push(entry);
            });

        ModulesDb { patterns }
    }

    pub fn find_modules(&self, modalias: &str) -> HashSet<String> {
        let idx = PREFIXES
            .iter()
            .enumerate()
            .find(|(_, prefix)| modalias.starts_with(*prefix))
            .map(|(idx, _)| idx)
            .unwrap_or(15);

        self.patterns[idx]
            .iter()
            .filter(|&(pattern, _)| modalias_matches(modalias, pattern))
            .map(|(_, module)| module.clone())
            .collect()
    }

    pub fn find_all_modules<'a>(
        &self,
        modalias_list: impl IntoIterator<Item = &'a str>,
    ) -> HashSet<String> {
        modalias_list
            .into_iter()
            .flat_map(|modalias| {
                let modules = self.find_modules(modalias);
                if modules.is_empty() {
                    tracing::trace!("No module found for modalias: {}", modalias);
                }
                modules
            })
            .collect()
    }

    pub fn stats(&self) -> HashMap<&'static str, usize> {
        PREFIXES
            .iter()
            .enumerate()
            .map(|(idx, name)| (name.trim_end_matches(':'), self.patterns[idx].len()))
            .chain(std::iter::once(("other", self.patterns[15].len())))
            .collect()
    }
}

impl Debug for ModulesDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModaliasDb")
            .field("stats", &self.stats())
            .finish()
    }
}

fn modalias_matches(modalias: &str, pattern: &str) -> bool {
    if !pattern.contains(['*', '?']) {
        return modalias == pattern;
    }

    let (mut m, mut p) = (modalias, pattern);
    let mut star = None;

    loop {
        match (m.chars().next(), p.chars().next()) {
            (Some(mc), Some('?')) => {
                m = &m[mc.len_utf8()..];
                p = &p[1..];
            }
            (_, Some('*')) => {
                p = &p[1..];
                while p.starts_with('*') {
                    p = &p[1..];
                }
                star = Some((m, p));
            }
            (Some(mc), Some(pc)) if mc == pc => {
                m = &m[mc.len_utf8()..];
                p = &p[pc.len_utf8()..];
            }
            (None, None) => return true,
            (None, Some(_)) => return can_match_empty(p),
            _ => match star {
                Some((m_star, p_star)) => {
                    if let Some(mc) = m_star.chars().next() {
                        m = &m_star[mc.len_utf8()..];
                        p = p_star;
                        star = Some((m, p_star));
                    } else {
                        return false;
                    }
                }
                None => return false,
            },
        }
    }
}

fn can_match_empty(pattern: &str) -> bool {
    let mut p = pattern;
    while !p.is_empty() {
        match p.chars().next() {
            Some('*') => p = &p[1..],
            Some('?') => return false,
            Some(c) => {
                let Some(next_p) = p[c.len_utf8()..].strip_prefix('*') else {
                    return false;
                };
                p = next_p;
            }
            None => break,
        }
    }
    true
}
