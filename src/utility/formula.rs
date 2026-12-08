//! Formules des actions d'objets (`docs/activity/ITEM_ACTION_SPEC.md`) : nombres, dés (`2d6`),
//! statistiques du lanceur et de la cible (`lanceur.force`, `cible.vie`), opérations, comparaisons
//! et logique (`et`, `ou`, `non`).
//!
//! Variables natives, sans préfixe, fournies par l'appelant ([`Context`]) : `heure` (0 à 23),
//! `minute` (0 à 59) et `jour` (numéro du jour depuis l'origine du temps de l'univers), selon
//! l'horloge de l'univers ; `groupe` (taille du groupe du joueur, lui compris), `presents`
//! (personnages au même endroit, lui compris), `lieu` (nom du lieu, vide sur une route),
//! `en_route` (vrai en voyage), `meteo` (temps qu'il fait : `canicule`, `beau`, `nuageux`,
//! `pluie`, `tempete`, vide sans météo) et `objet("Nom")` (exemplaires de l'objet dans son inventaire).
//!
//! Le texte est lu une fois ([`Formula::parse`]) puis évalué avec les valeurs des personnages
//! et un tirage de dés fournis par l'appelant : la lecture ne touche pas à la base.

use std::fmt;

/// Longueur maximale d'une formule (caractères).
pub const MAX_FORMULA: usize = 300;
const MAX_DICE: u32 = 100;
const MAX_SIDES: u32 = 1000;

/// À qui appartient une statistique citée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Who {
    Caster,
    Target,
}

impl Who {
    pub fn word(self) -> &'static str {
        match self {
            Who::Caster => "lanceur",
            Who::Target => "cible",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Num(f64),
    Bool(bool),
    Text(String),
}

impl Value {
    pub fn num(&self) -> Result<f64, FormulaError> {
        match self {
            Value::Num(n) => Ok(*n),
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Value::Text(_) => Err(FormulaError::new("formula__not_a_number", "")),
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Num(n) => *n != 0.0,
            Value::Bool(b) => *b,
            Value::Text(s) => !s.is_empty(),
        }
    }
}

/// Erreur de lecture ou de calcul : clé Fluent et morceau fautif.
#[derive(Debug, Clone, PartialEq)]
pub struct FormulaError {
    pub key: &'static str,
    pub detail: String,
}

impl FormulaError {
    pub fn new(key: &'static str, detail: impl Into<String>) -> Self {
        Self { key, detail: detail.into() }
    }
}

impl fmt::Display for FormulaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.key, self.detail)
    }
}

/// Heure de l'univers au moment du calcul (variables `heure`, `minute`, `jour`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldTime {
    pub hour: u32,
    pub minute: u32,
    pub day: u64,
}

/// Ce que les variables natives lisent, pour le joueur qui agit (le lanceur d'une action, le
/// joueur qui part sur une route). `None` : inconnu ici, la variable est une erreur.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    /// `None` : temps de l'univers à l'arrêt.
    pub time: Option<WorldTime>,
    pub group: Option<u32>,
    pub present: Option<u32>,
    /// Nom du lieu ; vide sur une route.
    pub place: Option<String>,
    pub on_road: Option<bool>,
    /// Temps qu'il fait (`canicule`, `beau`, `nuageux`, `pluie`, `tempete`) ; vide sans météo.
    pub weather: Option<String>,
    /// Exemplaires possédés, par nom d'objet en minuscules ([`item_key`]). Absent : 0.
    pub items: Option<std::collections::HashMap<String, u64>>,
}

/// Nom d'objet tel qu'il se compare dans `objet("…")` : sans casse ni espaces autour.
pub fn item_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Variable native d'une formule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Native {
    Hour,
    Minute,
    Day,
    Group,
    Present,
    Place,
    OnRoad,
    Weather,
}

impl Native {
    fn from_word(lower: &str) -> Option<Native> {
        match lower {
            "heure" | "heures" | "hour" | "hours" => Some(Native::Hour),
            "minute" | "minutes" => Some(Native::Minute),
            "jour" | "jours" | "day" | "days" => Some(Native::Day),
            "groupe" | "group" => Some(Native::Group),
            "presents" | "présents" | "present" | "présent" => Some(Native::Present),
            "lieu" | "place" => Some(Native::Place),
            "en_route" | "on_road" | "en_voyage" | "travelling" | "traveling" => Some(Native::OnRoad),
            "meteo" | "météo" | "weather" => Some(Native::Weather),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Native::Hour => "heure",
            Native::Minute => "minute",
            Native::Day => "jour",
            Native::Group => "groupe",
            Native::Present => "presents",
            Native::Place => "lieu",
            Native::OnRoad => "en_route",
            Native::Weather => "meteo",
        }
    }

    fn value(self, c: &Context) -> Result<Value, FormulaError> {
        let missing = || FormulaError::new("formula__no_context", self.word());
        let time = || c.time.ok_or_else(|| FormulaError::new("formula__no_clock", self.word()));
        Ok(match self {
            Native::Hour => Value::Num(time()?.hour as f64),
            Native::Minute => Value::Num(time()?.minute as f64),
            Native::Day => Value::Num(time()?.day as f64),
            Native::Group => Value::Num(c.group.ok_or_else(missing)? as f64),
            Native::Present => Value::Num(c.present.ok_or_else(missing)? as f64),
            Native::Place => Value::Text(c.place.clone().ok_or_else(missing)?),
            Native::OnRoad => Value::Bool(c.on_road.ok_or_else(missing)?),
            Native::Weather => Value::Text(c.weather.clone().ok_or_else(missing)?),
        })
    }
}

/// Un jet de dés fait pendant un calcul, pour l'annonce (`2d6 → 7`).
#[derive(Debug, Clone, PartialEq)]
pub struct Roll {
    pub count: u32,
    pub sides: u32,
    pub total: u32,
}

impl fmt::Display for Roll {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}d{} → {}", self.count, self.sides, self.total)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Num(f64),
    Text(String),
    Bool(bool),
    Var(Who, String),
    Native(Native),
    /// `objet("Nom")` : nom tel qu'écrit.
    Item(String),
    Dice(u32, u32),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

/// Nom de statistique tel qu'il s'écrit dans une formule : minuscules, espaces en `_`.
pub fn stat_key(name: &str) -> String {
    name.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("_")
}

/// Réécrit les mentions d'une statistique renommée (`lanceur.ancien` → `lanceur.nouveau`, de
/// même pour `cible.`, `joueur.`, etc.). Le reste du texte, textes entre guillemets compris, est
/// gardé tel quel.
pub fn rename_stat(text: &str, old: &str, new: &str) -> String {
    #[derive(PartialEq)]
    enum T {
        Ident(String),
        Dot,
        Other,
    }
    let chars: Vec<char> = text.chars().collect();
    let mut toks: Vec<(T, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        if c.is_whitespace() {
            i += 1;
            continue;
        } else if c.is_ascii_digit() {
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            toks.push((T::Other, start, i));
        } else if c.is_alphabetic() || c == '_' {
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            toks.push((T::Ident(chars[start..i].iter().collect()), start, i));
        } else if c == '"' || c == '\'' || c == '«' {
            let close = if c == '«' { '»' } else { c };
            i += 1;
            while i < chars.len() && chars[i] != close {
                i += 1;
            }
            i = (i + 1).min(chars.len());
            toks.push((T::Other, start, i));
        } else {
            i += 1;
            toks.push((if c == '.' { T::Dot } else { T::Other }, start, i));
        }
    }
    let (old, new) = (stat_key(old), stat_key(new));
    let owner = |t: &T| matches!(t, T::Ident(w) if matches!(w.to_lowercase().as_str(), "lanceur" | "caster" | "soi" | "self" | "joueur" | "player" | "cible" | "target"));
    let mut out = String::new();
    let mut last = 0;
    for k in 2..toks.len() {
        if let (T::Ident(w), true, true) = (&toks[k].0, toks[k - 1].0 == T::Dot, owner(&toks[k - 2].0)) {
            if stat_key(w) == old {
                out.extend(&chars[last..toks[k].1]);
                out.push_str(&new);
                last = toks[k].2;
            }
        }
    }
    out.extend(&chars[last..]);
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    text: String,
    expr: Expr,
}

impl Formula {
    pub fn parse(text: &str) -> Result<Formula, FormulaError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(FormulaError::new("formula__empty", ""));
        }
        if text.chars().count() > MAX_FORMULA {
            return Err(FormulaError::new("formula__too_long", MAX_FORMULA.to_string()));
        }
        let tokens = lex(text)?;
        let mut p = Parser { tokens, pos: 0 };
        let expr = p.or()?;
        if let Some(t) = p.peek() {
            return Err(FormulaError::new("formula__unexpected", t.show()));
        }
        Ok(Formula { text: text.to_string(), expr })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Statistiques citées (nom au format [`stat_key`]), sans doublon.
    pub fn refs(&self) -> Vec<(Who, String)> {
        let mut out = Vec::new();
        collect(&self.expr, &mut out);
        out
    }

    /// Calcule la formule sans contexte (les variables natives sont alors refusées) : voir
    /// [`Formula::eval_at`].
    #[cfg(test)] // seulement utilisé par les tests
    pub fn eval(&self, var: &dyn Fn(Who, &str) -> Option<Value>, roll: &mut dyn FnMut(u32) -> u32, rolls: &mut Vec<Roll>) -> Result<Value, FormulaError> {
        self.eval_at(var, &Context::default(), roll, rolls)
    }

    /// Calcule la formule. `var` donne la valeur d'une statistique (nom au format
    /// [`stat_key`]) ; `ctx`, les variables natives ; `roll(n)` tire un nombre entre 1 et `n`.
    /// Les jets faits sont ajoutés à `rolls`.
    pub fn eval_at(&self, var: &dyn Fn(Who, &str) -> Option<Value>, ctx: &Context, roll: &mut dyn FnMut(u32) -> u32, rolls: &mut Vec<Roll>) -> Result<Value, FormulaError> {
        eval(&self.expr, var, ctx, roll, rolls)
    }

    /// Objets cités par `objet("…")`, tels qu'écrits, sans doublon (comparés par [`item_key`]).
    pub fn items(&self) -> Vec<String> {
        fn walk(e: &Expr, out: &mut Vec<String>) {
            match e {
                Expr::Item(n) => {
                    if !out.iter().any(|o| item_key(o) == item_key(n)) {
                        out.push(n.clone());
                    }
                }
                Expr::Neg(a) | Expr::Not(a) => walk(a, out),
                Expr::Bin(_, a, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                Expr::Call(_, args) => args.iter().for_each(|a| walk(a, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&self.expr, &mut out);
        out
    }

    /// La formule dépend-elle de l'heure de l'univers ?
    #[cfg(test)] // seulement utilisé par les tests
    pub fn uses_time(&self) -> bool {
        fn walk(e: &Expr) -> bool {
            match e {
                Expr::Native(_) => true,
                Expr::Neg(a) | Expr::Not(a) => walk(a),
                Expr::Bin(_, a, b) => walk(a) || walk(b),
                Expr::Call(_, args) => args.iter().any(walk),
                _ => false,
            }
        }
        walk(&self.expr)
    }
}

fn collect(e: &Expr, out: &mut Vec<(Who, String)>) {
    match e {
        Expr::Var(w, n) => {
            if !out.iter().any(|(ow, on)| ow == w && on == n) {
                out.push((*w, n.clone()));
            }
        }
        Expr::Neg(a) | Expr::Not(a) => collect(a, out),
        Expr::Bin(_, a, b) => {
            collect(a, out);
            collect(b, out);
        }
        Expr::Call(_, args) => args.iter().for_each(|a| collect(a, out)),
        _ => {}
    }
}

const FUNCTIONS: &[(&str, &str, usize, usize)] = &[
    // (nom, alias, arguments min, max)
    ("min", "min", 1, 16),
    ("max", "max", 1, 16),
    ("arrondi", "round", 1, 1),
    ("plancher", "floor", 1, 1),
    ("plafond", "ceil", 1, 1),
    ("abs", "abs", 1, 1),
    ("alea", "rand", 2, 2),
];

fn function(name: &str) -> Option<(&'static str, usize, usize)> {
    let n = name.to_lowercase().replace('é', "e");
    FUNCTIONS.iter().find(|(f, alias, _, _)| *f == n || *alias == n).map(|(f, _, lo, hi)| (*f, *lo, *hi))
}

fn eval(e: &Expr, var: &dyn Fn(Who, &str) -> Option<Value>, t: &Context, roll: &mut dyn FnMut(u32) -> u32, rolls: &mut Vec<Roll>) -> Result<Value, FormulaError> {
    Ok(match e {
        Expr::Num(n) => Value::Num(*n),
        Expr::Text(s) => Value::Text(s.clone()),
        Expr::Bool(b) => Value::Bool(*b),
        Expr::Var(w, n) => var(*w, n).ok_or_else(|| FormulaError::new("formula__unknown_stat", format!("{}.{n}", w.word())))?,
        Expr::Native(n) => n.value(t)?,
        Expr::Item(name) => {
            let items = t.items.as_ref().ok_or_else(|| FormulaError::new("formula__no_context", "objet"))?;
            Value::Num(items.get(&item_key(name)).copied().unwrap_or(0) as f64)
        }
        Expr::Dice(count, sides) => {
            let total = (0..*count).map(|_| roll(*sides).clamp(1, *sides)).sum();
            rolls.push(Roll { count: *count, sides: *sides, total });
            Value::Num(total as f64)
        }
        Expr::Neg(a) => Value::Num(-eval(a, var, t, roll, rolls)?.num()?),
        Expr::Not(a) => Value::Bool(!eval(a, var, t, roll, rolls)?.truthy()),
        Expr::Bin(Op::And, a, b) => Value::Bool(eval(a, var, t, roll, rolls)?.truthy() && eval(b, var, t, roll, rolls)?.truthy()),
        Expr::Bin(Op::Or, a, b) => Value::Bool(eval(a, var, t, roll, rolls)?.truthy() || eval(b, var, t, roll, rolls)?.truthy()),
        Expr::Bin(op, a, b) => {
            let (x, y) = (eval(a, var, t, roll, rolls)?, eval(b, var, t, roll, rolls)?);
            match op {
                Op::Eq | Op::Ne => {
                    let same = match (&x, &y) {
                        (Value::Text(s), Value::Text(t)) => s.to_lowercase() == t.to_lowercase(),
                        (Value::Text(_), _) | (_, Value::Text(_)) => false,
                        _ => (x.num()? - y.num()?).abs() < 1e-9,
                    };
                    Value::Bool(if *op == Op::Eq { same } else { !same })
                }
                _ => {
                    let (x, y) = (x.num()?, y.num()?);
                    match op {
                        Op::Add => Value::Num(x + y),
                        Op::Sub => Value::Num(x - y),
                        Op::Mul => Value::Num(x * y),
                        Op::Div | Op::Rem if y == 0.0 => return Err(FormulaError::new("formula__division_by_zero", "")),
                        Op::Div => Value::Num(x / y),
                        Op::Rem => Value::Num(x % y),
                        Op::Lt => Value::Bool(x < y),
                        Op::Le => Value::Bool(x <= y),
                        Op::Gt => Value::Bool(x > y),
                        Op::Ge => Value::Bool(x >= y),
                        _ => unreachable!(),
                    }
                }
            }
        }
        Expr::Call(f, args) => {
            let mut v = Vec::with_capacity(args.len());
            for a in args {
                v.push(eval(a, var, t, roll, rolls)?.num()?);
            }
            Value::Num(match f.as_str() {
                "min" => v.iter().copied().fold(f64::INFINITY, f64::min),
                "max" => v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                "arrondi" => v[0].round(),
                "plancher" => v[0].floor(),
                "plafond" => v[0].ceil(),
                "abs" => v[0].abs(),
                "alea" => {
                    // Entier entre les deux bornes, incluses.
                    let (lo, hi) = (v[0].min(v[1]).ceil(), v[0].max(v[1]).floor());
                    if hi < lo || hi - lo >= u32::MAX as f64 {
                        return Err(FormulaError::new("formula__bad_range", ""));
                    }
                    let span = (hi - lo) as u32 + 1;
                    lo + (roll(span).clamp(1, span) - 1) as f64
                }
                _ => unreachable!(),
            })
        }
    })
}

// ---------------------------------------------------------------------------
// Lecture
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Dice(u32, u32),
    Ident(String),
    Text(String),
    Op(&'static str),
}

impl Tok {
    fn show(&self) -> String {
        match self {
            Tok::Num(n) => n.to_string(),
            Tok::Dice(c, s) => format!("{c}d{s}"),
            Tok::Ident(s) => s.clone(),
            Tok::Text(s) => format!("\"{s}\""),
            Tok::Op(o) => o.to_string(),
        }
    }
}

fn dice(count: &str, sides: &str) -> Result<Tok, FormulaError> {
    let bad = || FormulaError::new("formula__bad_dice", format!("{count}d{sides}"));
    let c: u32 = if count.is_empty() { 1 } else { count.parse().map_err(|_| bad())? };
    let s: u32 = sides.parse().map_err(|_| bad())?;
    if c == 0 || c > MAX_DICE || s == 0 || s > MAX_SIDES {
        return Err(bad());
    }
    Ok(Tok::Dice(c, s))
}

fn lex(text: &str) -> Result<Vec<Tok>, FormulaError> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let num: String = chars[start..i].iter().collect();
            // `2d6` : nombre de dés collé au `d`.
            if i + 1 < chars.len() && (chars[i] == 'd' || chars[i] == 'D') && chars[i + 1].is_ascii_digit() && !num.contains('.') {
                let s = i + 1;
                i = s;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                out.push(dice(&num, &chars[s..i].iter().collect::<String>())?);
                continue;
            }
            out.push(Tok::Num(num.parse().map_err(|_| FormulaError::new("formula__bad_number", num.clone()))?));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            // `d6` seul : un dé.
            let lower = word.to_lowercase();
            if let Some(sides) = lower.strip_prefix('d').filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())) {
                out.push(dice("", sides)?);
            } else {
                out.push(Tok::Ident(word));
            }
            continue;
        }
        if c == '"' || c == '\'' || c == '«' {
            let close = if c == '«' { '»' } else { c };
            let start = i + 1;
            let Some(len) = chars[start..].iter().position(|&d| d == close) else {
                return Err(FormulaError::new("formula__unclosed_text", ""));
            };
            out.push(Tok::Text(chars[start..start + len].iter().collect::<String>().trim().to_string()));
            i = start + len + 1;
            continue;
        }
        let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        let op = match two.as_str() {
            "<=" => Some("<="),
            ">=" => Some(">="),
            "==" => Some("="),
            "!=" | "<>" => Some("!="),
            "&&" => Some("et"),
            "||" => Some("ou"),
            _ => None,
        };
        if let Some(op) = op {
            out.push(Tok::Op(op));
            i += 2;
            continue;
        }
        let op = match c {
            '+' => "+",
            '-' | '−' => "-",
            '*' | '×' => "*",
            '/' => "/",
            '%' => "%",
            '(' => "(",
            ')' => ")",
            ',' | ';' => ",",
            '.' => ".",
            '<' => "<",
            '>' => ">",
            '≤' => "<=",
            '≥' => ">=",
            '≠' => "!=",
            '=' => "=",
            '!' => "non",
            _ => return Err(FormulaError::new("formula__unexpected", c.to_string())),
        };
        out.push(Tok::Op(op));
        i += 1;
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
}

fn word_op(t: &Tok) -> Option<&'static str> {
    match t {
        Tok::Op(o) => Some(o),
        Tok::Ident(w) => match w.to_lowercase().as_str() {
            "et" | "and" => Some("et"),
            "ou" | "or" => Some("ou"),
            "non" | "not" => Some("non"),
            _ => None,
        },
        _ => None,
    }
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn eat(&mut self, op: &str) -> bool {
        if self.peek().and_then(word_op) == Some(op) {
            self.pos += 1;
            return true;
        }
        false
    }

    fn expect(&mut self, op: &str) -> Result<(), FormulaError> {
        if self.eat(op) {
            Ok(())
        } else {
            Err(FormulaError::new("formula__expected", op.to_string()))
        }
    }

    fn or(&mut self) -> Result<Expr, FormulaError> {
        let mut e = self.and()?;
        while self.eat("ou") {
            e = Expr::Bin(Op::Or, Box::new(e), Box::new(self.and()?));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, FormulaError> {
        let mut e = self.not()?;
        while self.eat("et") {
            e = Expr::Bin(Op::And, Box::new(e), Box::new(self.not()?));
        }
        Ok(e)
    }

    fn not(&mut self) -> Result<Expr, FormulaError> {
        if self.eat("non") {
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.cmp()
    }

    fn cmp(&mut self) -> Result<Expr, FormulaError> {
        let e = self.add()?;
        for (s, op) in [("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt), ("=", Op::Eq), ("!=", Op::Ne)] {
            if self.eat(s) {
                return Ok(Expr::Bin(op, Box::new(e), Box::new(self.add()?)));
            }
        }
        Ok(e)
    }

    fn add(&mut self) -> Result<Expr, FormulaError> {
        let mut e = self.mul()?;
        loop {
            if self.eat("+") {
                e = Expr::Bin(Op::Add, Box::new(e), Box::new(self.mul()?));
            } else if self.eat("-") {
                e = Expr::Bin(Op::Sub, Box::new(e), Box::new(self.mul()?));
            } else {
                return Ok(e);
            }
        }
    }

    fn mul(&mut self) -> Result<Expr, FormulaError> {
        let mut e = self.unary()?;
        loop {
            let op = if self.eat("*") {
                Op::Mul
            } else if self.eat("/") {
                Op::Div
            } else if self.eat("%") {
                Op::Rem
            } else {
                return Ok(e);
            };
            e = Expr::Bin(op, Box::new(e), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, FormulaError> {
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, FormulaError> {
        let Some(t) = self.peek().cloned() else {
            return Err(FormulaError::new("formula__incomplete", ""));
        };
        self.pos += 1;
        match t {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Dice(c, s) => Ok(Expr::Dice(c, s)),
            Tok::Text(s) => Ok(Expr::Text(s)),
            Tok::Op("(") => {
                let e = self.or()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Ident(w) => {
                let lower = w.to_lowercase();
                match lower.as_str() {
                    "vrai" | "true" => return Ok(Expr::Bool(true)),
                    "faux" | "false" => return Ok(Expr::Bool(false)),
                    _ => {}
                }
                let who = match lower.as_str() {
                    "lanceur" | "caster" | "soi" | "self" | "joueur" | "player" => Some(Who::Caster),
                    "cible" | "target" => Some(Who::Target),
                    _ => None,
                };
                if let Some(who) = who {
                    self.expect(".").map_err(|_| FormulaError::new("formula__expected_stat", who.word()))?;
                    return match self.peek().cloned() {
                        Some(Tok::Ident(name)) => {
                            self.pos += 1;
                            Ok(Expr::Var(who, stat_key(&name)))
                        }
                        _ => Err(FormulaError::new("formula__expected_stat", who.word())),
                    };
                }
                if let Some(n) = Native::from_word(&lower) {
                    if self.peek().and_then(word_op) != Some("(") {
                        return Ok(Expr::Native(n));
                    }
                }
                if matches!(lower.as_str(), "objet" | "item") && self.eat("(") {
                    let Some(Tok::Text(name)) = self.peek().cloned() else {
                        return Err(FormulaError::new("formula__item_name", w));
                    };
                    self.pos += 1;
                    self.expect(")")?;
                    if name.trim().is_empty() {
                        return Err(FormulaError::new("formula__item_name", w));
                    }
                    return Ok(Expr::Item(name));
                }
                if self.eat("(") {
                    let Some((f, lo, hi)) = function(&w) else {
                        return Err(FormulaError::new("formula__unknown_function", w));
                    };
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.or()?);
                            if self.eat(")") {
                                break;
                            }
                            self.expect(",")?;
                        }
                    }
                    if args.len() < lo || args.len() > hi {
                        return Err(FormulaError::new("formula__bad_arguments", f));
                    }
                    return Ok(Expr::Call(f.to_string(), args));
                }
                Err(FormulaError::new("formula__unknown_word", w))
            }
            other => Err(FormulaError::new("formula__unexpected", other.show())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Result<Value, FormulaError> {
        let f = Formula::parse(text)?;
        let var = |w: Who, n: &str| match (w, n) {
            (Who::Caster, "force") => Some(Value::Num(4.0)),
            (Who::Caster, "points_de_vie") => Some(Value::Num(12.0)),
            (Who::Caster, "clé") => Some(Value::Bool(true)),
            (Who::Caster, "classe") => Some(Value::Text("Mage".into())),
            (Who::Target, "agilité") => Some(Value::Num(3.0)),
            _ => None,
        };
        // Dés truqués : toujours le maximum.
        let mut roll = |n: u32| n;
        f.eval(&var, &mut roll, &mut Vec::new())
    }

    #[test]
    fn arithmetic_dice_and_stats() {
        assert_eq!(run("1 + 2 * 3"), Ok(Value::Num(7.0)));
        assert_eq!(run("(1 + 2) * 3"), Ok(Value::Num(9.0)));
        assert_eq!(run("-2 + 5"), Ok(Value::Num(3.0)));
        assert_eq!(run("2d6 + lanceur.force"), Ok(Value::Num(16.0)));
        assert_eq!(run("d20"), Ok(Value::Num(20.0)));
        assert_eq!(run("lanceur.Points_de_vie / 4"), Ok(Value::Num(3.0)));
        assert_eq!(run("60 + lanceur.force * 5 - cible.agilité"), Ok(Value::Num(77.0)));
        assert_eq!(run("max(1, lanceur.force, 2)"), Ok(Value::Num(4.0)));
        assert_eq!(run("arrondi(2.6) + floor(1.9)"), Ok(Value::Num(4.0)));
        assert_eq!(run("alea(3, 5)"), Ok(Value::Num(5.0)));
        assert_eq!(run("7 % 4"), Ok(Value::Num(3.0)));
    }

    #[test]
    fn conditions() {
        assert_eq!(run("lanceur.force >= 3 et lanceur.clé"), Ok(Value::Bool(true)));
        assert_eq!(run("lanceur.force > 5 ou non lanceur.clé"), Ok(Value::Bool(false)));
        assert_eq!(run("lanceur.classe = \"mage\""), Ok(Value::Bool(true)));
        assert_eq!(run("lanceur.classe != 'guerrier' && cible.agilité < 4"), Ok(Value::Bool(true)));
        assert_eq!(run("!vrai"), Ok(Value::Bool(false)));
    }

    #[test]
    fn universe_time_variables() {
        let at = |text: &str, hour, minute, day| {
            let t = WorldTime { hour, minute, day };
            Formula::parse(text).unwrap().eval_at(&|_, _| None, &Context { time: Some(t), ..Context::default() }, &mut |n| n, &mut Vec::new())
        };
        let night = "heure >= 20 ou heure < 6";
        assert_eq!(at(night, 21, 0, 0), Ok(Value::Bool(true)));
        assert_eq!(at(night, 5, 59, 0), Ok(Value::Bool(true)));
        assert_eq!(at(night, 12, 0, 0), Ok(Value::Bool(false)));
        assert_eq!(at("heure * 60 + minute", 13, 30, 0), Ok(Value::Num(810.0)));
        assert_eq!(at("jour % 7 = 0", 0, 0, 14), Ok(Value::Bool(true)));
        assert_eq!(at("Hour >= 18 and days > 1", 19, 0, 2), Ok(Value::Bool(true)));
        assert!(Formula::parse(night).unwrap().uses_time());
        assert!(!Formula::parse("lanceur.force > 1").unwrap().uses_time());
        assert!(Formula::parse(night).unwrap().refs().is_empty(), "time is not a statistic");
        assert_eq!(run("heure > 3").unwrap_err().key, "formula__no_clock", "stopped clock");
    }

    #[test]
    fn a_renamed_stat_is_rewritten_in_formulas() {
        assert_eq!(rename_stat("lanceur.Points_de_vie / 4 + cible . points_de_vie", "Points de vie", "Vie max"), "lanceur.vie_max / 4 + cible . vie_max");
        assert_eq!(rename_stat("joueur.force >= 2 et lieu = \"force\" et objet(\"force\") > 0", "force", "Puissance"), "joueur.puissance >= 2 et lieu = \"force\" et objet(\"force\") > 0");
        assert_eq!(rename_stat("lanceur.forcee + force", "force", "x"), "lanceur.forcee + force");
    }

    #[test]
    fn group_place_and_inventory_variables() {
        let ctx = Context {
            time: None,
            group: Some(3),
            present: Some(5),
            place: Some("Temple".into()),
            on_road: Some(false),
            weather: Some("pluie".into()),
            items: Some([("barque".to_string(), 1), ("clé d'or".to_string(), 2)].into_iter().collect()),
        };
        let at = |text: &str| Formula::parse(text).unwrap().eval_at(&|_, _| None, &ctx, &mut |n| n, &mut Vec::new());
        assert_eq!(at("groupe >= 3 et presents > groupe"), Ok(Value::Bool(true)));
        assert_eq!(at("lieu = \"temple\" et non en_route"), Ok(Value::Bool(true)));
        assert_eq!(at("meteo = \"Pluie\" et météo != \"beau\""), Ok(Value::Bool(true)));
        assert_eq!(at("objet(\"Barque\") >= 1"), Ok(Value::Bool(true)));
        assert_eq!(at("objet(\" Clé d'or \") * 10"), Ok(Value::Num(20.0)));
        assert_eq!(at("item(\"Rame\")"), Ok(Value::Num(0.0)), "an item not owned counts 0");
        let f = Formula::parse("objet(\"Barque\") + objet(\"barque\") + objet(\"Rame\")").unwrap();
        assert_eq!(f.items(), vec!["Barque".to_string(), "Rame".to_string()]);
        assert_eq!(Formula::parse("objet(Barque)").unwrap_err().key, "formula__item_name");
        assert_eq!(Formula::parse("objet(\" \")").unwrap_err().key, "formula__item_name");
        assert_eq!(run("groupe > 1").unwrap_err().key, "formula__no_context");
        assert_eq!(run("objet(\"Barque\")").unwrap_err().key, "formula__no_context");
    }

    #[test]
    fn rolls_are_recorded() {
        let f = Formula::parse("2d6 + 1d4").unwrap();
        let mut rolls = Vec::new();
        let mut next = [3, 4, 2].into_iter();
        let mut roll = |_n: u32| next.next().unwrap();
        assert_eq!(f.eval(&|_, _| None, &mut roll, &mut rolls), Ok(Value::Num(9.0)));
        assert_eq!(rolls.iter().map(|r| r.to_string()).collect::<Vec<_>>(), vec!["2d6 → 7", "1d4 → 2"]);
    }

    #[test]
    fn references_are_listed() {
        assert_eq!(Formula::parse("lanceur.force + cible.Points de vie").unwrap_err().key, "formula__unexpected");
        let f = Formula::parse("lanceur.force + cible.points_de_vie - lanceur.force").unwrap();
        assert_eq!(f.refs(), vec![(Who::Caster, "force".to_string()), (Who::Target, "points_de_vie".to_string())]);
    }

    #[test]
    fn errors() {
        assert_eq!(Formula::parse("").unwrap_err().key, "formula__empty");
        assert_eq!(Formula::parse("1 +").unwrap_err().key, "formula__incomplete");
        assert_eq!(Formula::parse("(1 + 2").unwrap_err().key, "formula__expected");
        assert_eq!(Formula::parse("0d6").unwrap_err().key, "formula__bad_dice");
        assert_eq!(Formula::parse("200d6").unwrap_err().key, "formula__bad_dice");
        assert_eq!(Formula::parse("force + 1").unwrap_err().key, "formula__unknown_word");
        assert_eq!(Formula::parse("sqrt(4)").unwrap_err().key, "formula__unknown_function");
        assert_eq!(Formula::parse("lanceur.").unwrap_err().key, "formula__expected_stat");
        assert_eq!(Formula::parse("lanceur").unwrap_err().key, "formula__expected_stat");
        assert_eq!(Formula::parse("1 $ 2").unwrap_err().key, "formula__unexpected");
        assert_eq!(Formula::parse(&"1+".repeat(200)).unwrap_err().key, "formula__too_long");
        assert_eq!(run("1 / 0").unwrap_err().key, "formula__division_by_zero");
        assert_eq!(run("cible.force").unwrap_err().key, "formula__unknown_stat");
        assert_eq!(run("lanceur.classe + 1").unwrap_err().key, "formula__not_a_number");
    }
}
