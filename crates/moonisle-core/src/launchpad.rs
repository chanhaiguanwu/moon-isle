//! Pure launchpad filtering, ordering, and calculator logic.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
}

pub fn filter_apps<'a>(apps: &'a [AppEntry], query: &str) -> Vec<&'a AppEntry> {
    let q = query.trim().to_lowercase();
    let mut scored: Vec<(u8, &AppEntry)> = apps.iter().filter_map(|app| {
        let name = app.name.to_lowercase();
        let score = if q.is_empty() { 0 }
            else if name.starts_with(&q) { 0 }
            else if name.split_whitespace().any(|w| w.starts_with(&q)) { 1 }
            else if name.contains(&q) { 2 }
            else if initials(&name).starts_with(&q) { 3 }
            else { return None };
        Some((score, app))
    }).collect();
    scored.sort_by(|(sa, a), (sb, b)| sa.cmp(sb).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    scored.into_iter().map(|(_, app)| app).collect()
}

fn initials(s: &str) -> String {
    s.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect()
}

pub fn order_apps<'a>(apps: &'a [AppEntry], pinned: &[String], recent: &[String]) -> Vec<&'a AppEntry> {
    let rank = |path: &str| {
        if pinned.iter().any(|p| p.eq_ignore_ascii_case(path)) { (0, 0) }
        else if let Some(i) = recent.iter().position(|p| p.eq_ignore_ascii_case(path)) { (1, i) }
        else { (2, 0) }
    };
    let mut ordered: Vec<_> = apps.iter().collect();
    ordered.sort_by(|a, b| rank(&a.path).cmp(&rank(&b.path)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    ordered
}

pub fn eval_calc(query: &str) -> Option<f64> {
    if query.chars().count() > 256 {
        return None;
    }
    let mut p = Parser { chars: query.chars().filter(|c| !c.is_whitespace()).collect(), at: 0 };
    let value = p.expr()?;
    (p.at == p.chars.len() && value.is_finite()).then_some(value)
}

struct Parser { chars: Vec<char>, at: usize }
impl Parser {
    fn expr(&mut self) -> Option<f64> {
        let mut n = self.term()?;
        loop { match self.peek() {
            None => return Some(n),
            Some('+') => { self.at += 1; n += self.term()?; },
            Some('-') => { self.at += 1; n -= self.term()?; },
            _ => return Some(n),
        }}
    }
    fn term(&mut self) -> Option<f64> {
        let mut n = self.factor()?;
        loop { match self.peek() {
            None => return Some(n),
            Some('*') => { self.at += 1; n *= self.factor()?; },
            Some('/') => { self.at += 1; let d = self.factor()?; if d == 0.0 { return None; } n /= d; },
            _ => return Some(n),
        }}
    }
    fn factor(&mut self) -> Option<f64> {
        match self.peek()? {
            '+' => { self.at += 1; self.factor() },
            '-' => { self.at += 1; Some(-self.factor()?) },
            '(' => { self.at += 1; let n = self.expr()?; if self.peek()? != ')' { return None; } self.at += 1; Some(n) },
            _ => {
                let start = self.at; let mut dot = false;
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() { self.at += 1; }
                    else if c == '.' && !dot { dot = true; self.at += 1; }
                    else { break; }
                }
                if self.at == start || self.chars[start..self.at].iter().all(|c| *c == '.') { return None; }
                self.chars[start..self.at].iter().collect::<String>().parse().ok()
            }
        }
    }
    fn peek(&self) -> Option<char> { self.chars.get(self.at).copied() }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn apps() -> Vec<AppEntry> { vec![AppEntry { name: "Visual Studio Code".into(), path: "vscode".into() }, AppEntry { name: "Calculator".into(), path: "calc".into() }, AppEntry { name: "Calendar App".into(), path: "calendar".into() }] }
    #[test] fn filters_prefix_substring_and_initials() { let a=apps(); assert_eq!(filter_apps(&a,"cal").len(),2); assert_eq!(filter_apps(&a,"vsc")[0].path,"vscode"); }
    #[test] fn calculator_obeys_precedence_and_rejects_invalid() { assert_eq!(eval_calc("(2+3)*4.5"),Some(22.5)); assert_eq!(eval_calc("1/0"),None); assert_eq!(eval_calc("2+"),None); }
    #[test] fn pinned_and_recent_are_first() { let a=apps(); let o=order_apps(&a,&["vscode".into()],&["calendar".into()]); assert_eq!(o[0].path,"vscode"); assert_eq!(o[1].path,"calendar"); }
}
