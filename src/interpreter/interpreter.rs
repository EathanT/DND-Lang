use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;

use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::lang::{Creature, DiceNotation, Dndp, IntExpr, Modifiers};

#[derive(Debug)]
pub enum Error {
    CreatureNotFound(String),
    UnknownField { creature: String, field: String },
    CreatureExists(String),
    AlreadyInInitiative(String),
    NotInInitiative(String),
    EmptyInitiative,
    Overflow,
    InvalidDice(DiceNotation),
    CreatureFile { path: String, reason: String },
    ProgramFile { path: String, reason: String },

    InvalidCommand { line: usize, reason: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::CreatureNotFound(name) => write!(f, "creature '{}' not found", name),
            Error::UnknownField { creature, field } => {
                write!(f, "creature '{}' has no field '{}'", creature, field)
            }
            Error::CreatureExists(name) => write!(f, "creature '{}' already exists", name),
            Error::AlreadyInInitiative(name) => {
                write!(f, "'{}' is already in initiative", name)
            }
            Error::NotInInitiative(name) => write!(f, "'{}' is not in initiative", name),
            Error::EmptyInitiative => write!(f, "initiative is empty"),
            Error::Overflow => write!(f, "integer overflow"),
            Error::InvalidDice(dice) => write!(
                f,
                "invalid dice (need count >= 0 and sides >= 1): {:?}",
                dice
            ),
            Error::CreatureFile { path, reason } => {
                write!(f, "could not load creature file '{}': {}", path, reason)
            }
            Error::ProgramFile { path, reason } => {
                write!(f, "could not load program file '{}': {}", path, reason)
            }
            Error::InvalidCommand { line, reason } => write!(f, "line {}: {}", line, reason),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct InitEntry {
    pub name: String,
    pub roll: i64,
    /// Dex modifier at the time of joining; first tie-breaker.
    pub dex_mod: i64,
}

/// Initiative order plus whose turn it is.
#[derive(Debug, Default)]
pub struct InitTracker {
    /// Global initiative order, highest roll first.
    pub initiative: Vec<InitEntry>,
    /// Index into `initiative` of the creature whose turn it is.
    /// `None` until the first `InitStep`.
    pub turn: Option<usize>,
}

impl InitTracker {
    /// Name of the creature whose turn it currently is.
    #[allow(dead_code)] // public API; used by tests
    pub fn current(&self) -> Option<&str> {
        self.turn
            .and_then(|t: usize| self.initiative.get(t))
            .map(|e: &InitEntry| e.name.as_str())
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.initiative
            .iter()
            .position(|e: &InitEntry| e.name == name)
    }

    /// Insert keeping the list sorted high-to-low. Ties on roll are broken by
    /// dex modifier (higher goes first). If roll and dex modifier are both
    /// equal, the newcomer is paired against the *last* tied entry only and
    /// they roll off (d20 each, repeated until they differ): the winner goes
    /// first. The current turn keeps pointing at the same creature.
    fn insert(&mut self, entry: InitEntry, rng: &mut StdRng) -> Result<()> {
        let key = |e: &InitEntry| (e.roll, e.dex_mod);
        // First entry the newcomer strictly outranks; any exact ties sit
        // immediately before it because the list is sorted.
        let mut idx: usize = self
            .initiative
            .iter()
            .position(|e: &InitEntry| key(&entry) > key(e))
            .unwrap_or(self.initiative.len());
        if idx > 0 && key(&self.initiative[idx - 1]) == key(&entry) {
            if roll_off(rng)? {
                idx -= 1;
            }
        }
        self.initiative.insert(idx, entry);
        if let Some(t) = self.turn {
            if idx <= t {
                self.turn = Some(t + 1);
            }
        }
        Ok(())
    }

    /// Remove by index and fix up `turn`. If the current creature is removed,
    /// the next step lands on whoever slides into its slot.
    fn remove(&mut self, idx: usize) {
        self.initiative.remove(idx);
        if let Some(t) = self.turn {
            self.turn = if self.initiative.is_empty() {
                None
            } else if idx < t {
                Some(t - 1)
            } else if idx == t {
                t.checked_sub(1)
            } else {
                Some(t)
            };
        }
    }

    /// Advance to the next creature (wrapping) and return its name.
    fn step(&mut self) -> Result<String> {
        if self.initiative.is_empty() {
            return Err(Error::EmptyInitiative);
        }
        let next: usize = match self.turn {
            None => 0,
            Some(t) => (t + 1) % self.initiative.len(),
        };
        self.turn = Some(next);
        Ok(self.initiative[next].name.clone())
    }
}

pub enum Dndi {
    Interpreter {
        /// All creatures, indexed by name.
        creature_tracker: HashMap<String, Creature>,
        rng_source: StdRng,
        init_tracker: InitTracker,
        /// When true, every instruction is printed to stderr as it runs.
        debug: bool,
    },
}

impl Dndi {
    // Interpret DND Lang source code directly.
    // Each line is one command, executed immediately. Tokens are separated by
    // whitespace; "double quoted" text is a single token. `#` starts a comment
    // (outside quotes). Command parsing lives in `parse_command` so that
    // `creature program` can reuse it to compile stored programs.
    pub fn interpret_source(&mut self, source: &str) -> Result<()> {
        for (line_index, raw_line) in source.lines().enumerate() {
            let line_number = line_index + 1;

            let tokens: Vec<String> =
                tokenize(raw_line).map_err(|reason| Error::InvalidCommand {
                    line: line_number,
                    reason,
                })?;

            // Ignore blank lines and comments
            if tokens.is_empty() {
                continue;
            }

            let command = parse_command(&tokens, line_number, 0)?;

            // Immediately execute the constructed instruction.
            self.interpret(&command)?;
        }

        Ok(())
    }

    /// `debug`: print each instruction (to stderr) as it is interpreted.
    pub fn new(debug: bool) -> Self {
        Self::with_rng(StdRng::from_entropy(), debug)
    }

    /// Deterministic dice, for tests and replays.
    #[allow(dead_code)] // public API; used by tests
    pub fn with_seed(seed: u64, debug: bool) -> Self {
        Self::with_rng(StdRng::seed_from_u64(seed), debug)
    }

    fn with_rng(rng_source: StdRng, debug: bool) -> Self {
        Dndi::Interpreter {
            creature_tracker: HashMap::new(),
            rng_source,
            init_tracker: InitTracker::default(),
            debug,
        }
    }

    // format the game state for display : )
    pub fn format_state(&mut self) -> Result<String> {
        let Dndi::Interpreter {
            creature_tracker,
            init_tracker,
            rng_source,
            ..
        } = self;

        let mut output = String::new();

        output.push_str("================================\n");
        output.push_str("       DND LANG GAME STATE\n");
        output.push_str("================================\n\n");

        // Display creatures in alpha(beta)betical order
        output.push_str("CREATURES\n\n");

        let mut names: Vec<&String> = creature_tracker.keys().collect();
        names.sort();

        if names.is_empty() {
            output.push_str("  No creatures created.\n");
        }

        for name in names {
            let c: &Creature = &creature_tracker[name];
            let hp: i64 = eval(rng_source, creature_tracker, &c.hp)?;
            let max_hp: i64 = eval(rng_source, creature_tracker, &c.max_hp)?;

            let status = if hp <= 0 { " [DEFEATED]" } else { "" };

            output.push_str(&format!("  {}{}\n", c.name, status));
            output.push_str(&format!("    HP:  {}/{}\n", hp, max_hp));
            let ac: i64 = eval(rng_source, creature_tracker, &c.ac)?;
            let base_ac: i64 = eval(rng_source, creature_tracker, &c.base_ac)?;
            output.push_str(&format!("    AC:  {} (base {})\n", ac, base_ac));

            let abilities: [(&str, &IntExpr, &IntExpr, &str); 5] = [
                ("DEX", &c.dex, &c.modifiers.dex, "\n"),
                ("STR", &c.str_, &c.modifiers.str_, "\n"),
                ("INT", &c.int, &c.modifiers.int, "\n"),
                ("WIS", &c.wis, &c.modifiers.wis, "\n"),
                ("CON", &c.con, &c.modifiers.con, "\n\n"),
            ];
            for (label, score, modifier, end) in abilities {
                let score: i64 = eval(rng_source, creature_tracker, score)?;
                let modifier: i64 = eval(rng_source, creature_tracker, modifier)?;
                output.push_str(&format!("    {}: {} ({:+}){}", label, score, modifier, end));
            }
        }

        // Display init
        output.push_str("INITIATIVE\n\n");

        if init_tracker.initiative.is_empty() {
            output.push_str("  Initiative is empty.\n");
        }

        for (index, entry) in init_tracker.initiative.iter().enumerate() {
            let marker = if init_tracker.turn == Some(index) {
                " <-- CURRENT TURN"
            } else {
                ""
            };

            output.push_str(&format!(
                "  {}. {} ({}){}\n",
                index + 1,
                entry.name,
                entry.roll,
                marker
            ));
        }

        output.push_str("\n=========================:)=======\n");

        Ok(output)
    }

    pub fn interpret(&mut self, prog: &Dndp) -> Result<()> {
        self.exec(prog, 0)
    }

    /// Run one instruction. `depth` is how many programs/branches deep we are;
    /// it only affects how debug output is indented.
    ///
    /// Control flow runs in a loop rather than by recursion wherever the next
    /// thing to run is the *last* thing this instruction does: the second half
    /// of a `Sequence`, the chosen branch of a `RollRun`, and the program
    /// started by `init step`. So a chain of `init step`s (a program that ends
    /// by stepping to the next creature, whose program ends by stepping, ...)
    /// uses constant stack and can run for as long as it likes. Only the first
    /// half of a `Sequence` is run by a nested call, and that returns before
    /// the second half starts.
    fn exec(&mut self, prog: &Dndp, depth: usize) -> Result<()> {
        let base_depth: usize = depth;
        let mut depth: usize = depth;
        let mut cur: Dndp = prog.clone();

        loop {
            let Dndi::Interpreter { debug, .. } = &*self;
            // A Sequence is just plumbing; its children print themselves.
            if *debug && !matches!(cur, Dndp::Sequence(_, _)) {
                eprintln!("[debug] {}{}", "  ".repeat(depth), describe(&cur));
            }

            cur = match cur {
                Dndp::Sequence(a, b) => {
                    self.exec(&a, depth)?;
                    *b
                }

                Dndp::RollRun {
                    roll,
                    dc,
                    then,
                    otherwise,
                } => {
                    let Dndi::Interpreter {
                        creature_tracker,
                        rng_source,
                        debug,
                        ..
                    } = &mut *self;
                    let total: i64 = eval(rng_source, creature_tracker, &roll)?;
                    let dc_value: i64 = eval(rng_source, creature_tracker, &dc)?;
                    let passed: bool = total >= dc_value;
                    if *debug {
                        eprintln!(
                            "[debug] {}  rolled {} vs DC {}: {}",
                            "  ".repeat(depth),
                            total,
                            dc_value,
                            if passed { "cleared" } else { "failed" }
                        );
                    }
                    depth += 1;
                    if passed {
                        *then
                    } else {
                        *otherwise
                    }
                }

                Dndp::InitStep => {
                    let Dndi::Interpreter {
                        creature_tracker,
                        init_tracker,
                        ..
                    } = &mut *self;
                    let name: String = init_tracker.step()?;
                    let program: Option<Box<Dndp>> = creature_tracker
                        .get(&name)
                        .and_then(|c: &Creature| c.program.clone());
                    match program {
                        Some(program) => {
                            // Same indentation for every chained step.
                            depth = base_depth + 1;
                            *program
                        }
                        None => return Ok(()),
                    }
                }

                leaf => return self.exec_leaf(&leaf),
            };
        }
    }

    /// Run an instruction that has no control flow of its own.
    fn exec_leaf(&mut self, prog: &Dndp) -> Result<()> {
        if let Dndp::Display = prog {
            println!("{}", self.format_state()?);
            return Ok(());
        }

        let Dndi::Interpreter {
            creature_tracker,
            rng_source,
            init_tracker,
            ..
        } = &mut *self;

        match prog {
            Dndp::Noop => Ok(()),

            Dndp::CreatureCreate { name, file } => {
                if creature_tracker.contains_key(name) {
                    return Err(Error::CreatureExists(name.clone()));
                }
                let creature: Creature = load_creature(name, file, rng_source, creature_tracker)?;
                creature_tracker.insert(name.clone(), creature);
                Ok(())
            }

            Dndp::CreatureDestroy { name } => {
                creature_tracker
                    .remove(name)
                    .ok_or_else(|| Error::CreatureNotFound(name.clone()))?;
                if let Some(idx) = init_tracker.position(name) {
                    init_tracker.remove(idx);
                }
                Ok(())
            }

            Dndp::CreatureHurt {
                source,
                target,
                amount,
            } => {
                require(creature_tracker, source)?;
                require(creature_tracker, target)?;
                let n: i64 = eval(rng_source, creature_tracker, amount)?;
                let current: i64 = get(rng_source, creature_tracker, target, "hp")?;
                let new_hp: i64 = current.checked_sub(n).ok_or(Error::Overflow)?;
                let c: &mut Creature = creature_tracker.get_mut(target).expect("checked above");
                c.hp = IntExpr::Literal(new_hp);
                Ok(())
            }

            Dndp::CreatureHeal {
                source,
                target,
                amount,
            } => {
                require(creature_tracker, source)?;
                require(creature_tracker, target)?;
                let n: i64 = eval(rng_source, creature_tracker, amount)?;
                let current: i64 = get(rng_source, creature_tracker, target, "hp")?;
                let max_hp: i64 = get(rng_source, creature_tracker, target, "max_hp")?;
                let new_hp: i64 = current.checked_add(n).ok_or(Error::Overflow)?;
                let c: &mut Creature = creature_tracker.get_mut(target).expect("checked above");
                c.hp = IntExpr::Literal(new_hp.min(max_hp));
                Ok(())
            }

            Dndp::CreatureEdit { name, field, value } => {
                require(creature_tracker, name)?;
                // Evaluate first (it may read this very creature), then store.
                let n: i64 = eval(rng_source, creature_tracker, value)?;
                let c: &mut Creature = creature_tracker.get_mut(name).expect("checked above");
                let slot: &mut IntExpr =
                    field_mut(c, field).ok_or_else(|| Error::UnknownField {
                        creature: name.clone(),
                        field: field.clone(),
                    })?;
                *slot = IntExpr::Literal(n);
                Ok(())
            }

            Dndp::CreatureProgram { name, program } => {
                let c: &mut Creature = creature_tracker
                    .get_mut(name)
                    .ok_or_else(|| Error::CreatureNotFound(name.clone()))?;
                c.program = Some(program.clone());
                Ok(())
            }

            Dndp::InitAdd {
                name,
                roll: given_roll,
            } => {
                require(creature_tracker, name)?;
                if init_tracker.position(name).is_some() {
                    return Err(Error::AlreadyInInitiative(name.clone()));
                }
                let dex_mod: i64 = get(rng_source, creature_tracker, name, "dex_mod")?;
                let initiative_roll: i64 = match given_roll {
                    Some(r) => i64::from(*r),
                    None => {
                        // d20 + dex modifier
                        let expr: IntExpr = IntExpr::Add(
                            Box::new(IntExpr::Roll(DiceNotation::literal(1, 20))),
                            Box::new(IntExpr::Literal(dex_mod)),
                        );
                        eval(rng_source, creature_tracker, &expr)?
                    }
                };
                init_tracker.insert(
                    InitEntry {
                        name: name.clone(),
                        roll: initiative_roll,
                        dex_mod,
                    },
                    rng_source,
                )?;
                Ok(())
            }

            Dndp::InitRemove { name } => {
                let idx: usize = init_tracker
                    .position(name)
                    .ok_or_else(|| Error::NotInInitiative(name.clone()))?;
                init_tracker.remove(idx);
                Ok(())
            }

            Dndp::Display | Dndp::Sequence(_, _) | Dndp::RollRun { .. } | Dndp::InitStep => {
                unreachable!("control flow is handled in exec")
            }
        }
    }
}

// ---- helpers ---------------------------------------------------------

// ---- source parsing --------------------------------------------------

/// How deeply `creature program` may nest (a program file that itself
/// contains `creature program`, ...). Stops a file from including itself.
const MAX_PROGRAM_DEPTH: usize = 8;

/// Split a line into tokens. Whitespace separates tokens, `"..."` groups
/// text (spaces and `#` included) into one token, and an unquoted `#` starts
/// a comment that runs to the end of the line.
fn tokenize(line: &str) -> std::result::Result<Vec<String>, String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quote = false;

    for ch in line.chars() {
        if in_quote {
            if ch == '"' {
                in_quote = false;
            } else {
                current.push(ch);
            }
        } else if ch == '"' {
            in_quote = true;
            in_token = true; // so "" is an (empty) token
        } else if ch == '#' {
            break;
        } else if ch.is_whitespace() {
            if in_token {
                tokens.push(std::mem::take(&mut current));
                in_token = false;
            }
        } else {
            current.push(ch);
            in_token = true;
        }
    }

    if in_quote {
        return Err("Unterminated string literal".to_string());
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Turn one tokenized line into an instruction.
fn parse_command(tokens: &[String], line_number: usize, depth: usize) -> Result<Dndp> {
    let invalid = |reason: String| Error::InvalidCommand {
        line: line_number,
        reason,
    };
    let toks: Vec<&str> = tokens.iter().map(String::as_str).collect();

    let command = match toks.as_slice() {
        // creature create NAME FILE
        ["creature", "create", name, file] => Dndp::CreatureCreate {
            name: (*name).to_string(),
            file: (*file).to_string(),
        },

        // creature destroy NAME
        ["creature", "destroy", name] => Dndp::CreatureDestroy {
            name: (*name).to_string(),
        },

        // creature hurt SOURCE TARGET AMOUNT
        // AMOUNT may contain spaces (e.g. `d3 + 3`); see parse_amount
        ["creature", "hurt", source, target, amount @ ..] if !amount.is_empty() => {
            Dndp::CreatureHurt {
                source: (*source).to_string(),
                target: (*target).to_string(),
                amount: parse_amount(&amount.join("")).map_err(invalid)?,
            }
        }

        // creature heal SOURCE TARGET AMOUNT
        ["creature", "heal", source, target, amount @ ..] if !amount.is_empty() => {
            Dndp::CreatureHeal {
                source: (*source).to_string(),
                target: (*target).to_string(),
                amount: parse_amount(&amount.join("")).map_err(invalid)?,
            }
        }

        // creature edit NAME FIELD AMOUNT
        // Evaluates AMOUNT now and stores the number in the field.
        ["creature", "edit", name, field, value @ ..] if !value.is_empty() => Dndp::CreatureEdit {
            name: (*name).to_string(),
            field: (*field).to_string(),
            value: parse_amount(&value.join("")).map_err(invalid)?,
        },

        // creature program NAME "PROGRAM.dnd"
        // creature program NAME "creature hurt hero goblin 2"
        ["creature", "program", name, body] => Dndp::CreatureProgram {
            name: (*name).to_string(),
            program: Box::new(parse_program(body, line_number, depth)?),
        },

        // run PROG if ROLL clear DC
        // run PROG if ROLL clear DC else PROG
        // ROLL and DC are amount expressions (spaces allowed, see
        // parse_amount), e.g. `d20 + 3`. If ROLL >= DC the first PROG runs,
        // otherwise the `else` PROG, if any. Each PROG is a quoted file path
        // or inline source, as in `creature program`.
        ["run", then, "if", rest @ ..] => {
            let clear_at = rest
                .iter()
                .position(|t| *t == "clear")
                .ok_or_else(|| invalid("Expected 'clear' in run condition".to_string()))?;
            let (roll_tokens, after) = (&rest[..clear_at], &rest[clear_at + 1..]);
            let (dc_tokens, otherwise): (&[&str], Dndp) = match after {
                [dc @ .., "else", otherwise] => (dc, parse_program(otherwise, line_number, depth)?),
                _ => (after, Dndp::Noop),
            };
            if roll_tokens.is_empty() {
                return Err(invalid("Expected an expression before 'clear'".to_string()));
            }
            if dc_tokens.is_empty() {
                return Err(invalid("Expected a DC after 'clear'".to_string()));
            }
            Dndp::RollRun {
                roll: parse_amount(&roll_tokens.join("")).map_err(invalid)?,
                dc: parse_amount(&dc_tokens.join("")).map_err(invalid)?,
                then: Box::new(parse_program(then, line_number, depth)?),
                otherwise: Box::new(otherwise),
            }
        }

        // init add NAME
        ["init", "add", name] => Dndp::InitAdd {
            name: (*name).to_string(),
            roll: None,
        },

        // init add NAME ROLL
        ["init", "add", name, roll] => {
            let roll = roll.parse::<u32>().map_err(|_| {
                invalid(format!(
                    "Expected integer initiative roll, found '{}'",
                    roll
                ))
            })?;
            Dndp::InitAdd {
                name: (*name).to_string(),
                roll: Some(roll),
            }
        }

        // init remove NAME
        ["init", "remove", name] => Dndp::InitRemove {
            name: (*name).to_string(),
        },

        // init step
        ["init", "step"] => Dndp::InitStep,

        // display
        ["display"] => Dndp::Display,

        _ => {
            return Err(invalid(format!(
                "Unknown or malformed command: '{}'",
                toks.join(" ")
            )));
        }
    };
    Ok(command)
}

/// Compile the string given to `creature program` into a single instruction.
/// A string ending in `.dnd` is a path to a source file; anything else is
/// the program's source text itself (one command per line).
fn parse_program(body: &str, line_number: usize, depth: usize) -> Result<Dndp> {
    if depth >= MAX_PROGRAM_DEPTH {
        return Err(Error::InvalidCommand {
            line: line_number,
            reason: format!(
                "Programs nested more than {} levels deep",
                MAX_PROGRAM_DEPTH
            ),
        });
    }

    let is_file = body.ends_with(".dnd") && !body.contains('\n');
    let (source, origin): (String, String) = if is_file {
        let text = fs::read_to_string(body).map_err(|e| Error::ProgramFile {
            path: body.to_string(),
            reason: e.to_string(),
        })?;
        (text, format!("program '{}'", body))
    } else {
        (body.to_string(), "inline program".to_string())
    };

    parse_source(&source, depth + 1).map_err(|e| match e {
        // Report inner errors at the line that defined the program.
        Error::InvalidCommand { line, reason } => Error::InvalidCommand {
            line: line_number,
            reason: format!("in {} line {}: {}", origin, line, reason),
        },
        other => other,
    })
}

/// Parse a whole source text into one instruction: its commands chained with
/// `Sequence`, or `Noop` if there are none. Nothing is executed.
fn parse_source(source: &str, depth: usize) -> Result<Dndp> {
    let mut commands: Vec<Dndp> = Vec::new();
    for (line_index, raw_line) in source.lines().enumerate() {
        let line_number = line_index + 1;
        let tokens = tokenize(raw_line).map_err(|reason| Error::InvalidCommand {
            line: line_number,
            reason,
        })?;
        if tokens.is_empty() {
            continue;
        }
        commands.push(parse_command(&tokens, line_number, depth)?);
    }

    let mut rest = commands.into_iter().rev();
    let Some(last) = rest.next() else {
        return Ok(Dndp::Noop);
    };
    Ok(rest.fold(last, |acc, cmd| {
        Dndp::Sequence(Box::new(cmd), Box::new(acc))
    }))
}

// Amount expressions: dice and integers joined with +, - and *.
// `*` binds tighter than `+` and `-`; operators of equal precedence group
// left to right. There are no parentheses.
// examps:
// 5
// 2d6
// d20
// 2d6+3
// d3 + 3
// 1d8-2
// 2d6 + d4 - 1
// 2 + 3 * 4        (= 14)
// 2d6 * 2 + d4
// hero.str_mod + d6     (NAME.FIELD reads a creature's stat; see IntExpr::Get)
//
// Each dice term (count + sides only) becomes an IntExpr::Roll, each integer
// an IntExpr::Literal. A "modifier" is just another term, so `2d8+3` and
// `2d8 + 3` parse to the same tree.
// Products fold into IntExpr::Mult, and the products are then folded left to
// right into IntExpr::Add / IntExpr::Sub.

fn parse_amount(text: &str) -> std::result::Result<IntExpr, String> {
    // Whitespace is insignificant: `d3 + 3` == `d3+3`.
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if text.is_empty() {
        return Err("Empty amount expression".to_string());
    }

    // Split into (is_negative, term) pairs at each + or -.
    let mut terms: Vec<(bool, &str)> = Vec::new();
    let mut negative = false;
    let mut start = 0;
    for (i, ch) in text.char_indices() {
        if ch == '+' || ch == '-' {
            // A sign at the very start (or right after another sign) has no
            // term before it; it just sets the sign of the next term.
            if i > start {
                terms.push((negative, &text[start..i]));
                negative = false;
            }
            negative ^= ch == '-';
            start = i + 1;
        }
    }
    if start >= text.len() {
        return Err(format!("Invalid amount expression: {}", text));
    }
    terms.push((negative, &text[start..]));

    let mut expr: Option<IntExpr> = None;
    for (negative, term) in terms {
        let value = parse_product(term)?;
        expr = Some(match (expr, negative) {
            (None, false) => value,
            (None, true) => IntExpr::Sub(Box::new(IntExpr::Literal(0)), Box::new(value)),
            (Some(acc), false) => IntExpr::Add(Box::new(acc), Box::new(value)),
            (Some(acc), true) => IntExpr::Sub(Box::new(acc), Box::new(value)),
        });
    }
    Ok(expr.expect("at least one term"))
}

/// One or more factors joined with `*`, folded left to right.
fn parse_product(text: &str) -> std::result::Result<IntExpr, String> {
    let mut factors = text.split('*');
    let first = parse_factor(factors.next().unwrap_or(""))?;
    factors.try_fold(first, |acc, factor| {
        Ok(IntExpr::Mult(
            Box::new(acc),
            Box::new(parse_factor(factor)?),
        ))
    })
}

/// A single factor: an integer (`5`), dice (`d20`, `2d6`) or a stat
/// reference (`hero.hp`).
fn parse_factor(token: &str) -> std::result::Result<IntExpr, String> {
    if let Ok(value) = token.parse::<i64>() {
        return Ok(IntExpr::Literal(value));
    }

    // NAME.FIELD reads a creature's stat, e.g. hero.hp or goblin.dex_mod
    if let Some((creature, field)) = token.split_once('.') {
        let name_ok = creature
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphabetic() || ch == '_');
        if !name_ok || field.is_empty() {
            return Err(format!("Invalid stat reference: {}", token));
        }
        return Ok(IntExpr::Get(creature.to_string(), field.to_string()));
    }

    let d_index = token
        .find('d')
        .or_else(|| token.find('D'))
        .ok_or_else(|| format!("Invalid damage expression: {}", token))?;

    let count_text = &token[..d_index];
    let sides_text = &token[d_index + 1..];

    // A missing count means one die
    let count = if count_text.is_empty() {
        1
    } else {
        count_text
            .parse::<i64>()
            .map_err(|_| format!("Invalid dice count: {}", count_text))?
    };

    let sides = sides_text
        .parse::<i64>()
        .map_err(|_| format!("Invalid dice sides: {}", sides_text))?;

    if sides < 1 {
        return Err("Dice must have at least one side".to_string());
    }

    Ok(IntExpr::Roll(DiceNotation::literal(count, sides)))
}

// ---- debug output ----------------------------------------------------

/// One-line, source-like description of an instruction (for debug output).
fn describe(prog: &Dndp) -> String {
    match prog {
        Dndp::Noop => "noop".to_string(),
        Dndp::CreatureCreate { name, file } => format!("creature create {} {}", name, file),
        Dndp::CreatureDestroy { name } => format!("creature destroy {}", name),
        Dndp::CreatureHurt {
            source,
            target,
            amount,
        } => format!("creature hurt {} {} {}", source, target, fmt_expr(amount)),
        Dndp::CreatureHeal {
            source,
            target,
            amount,
        } => format!("creature heal {} {} {}", source, target, fmt_expr(amount)),
        Dndp::CreatureEdit { name, field, value } => {
            format!("creature edit {} {} {}", name, field, fmt_expr(value))
        }
        Dndp::CreatureProgram { name, .. } => format!("creature program {} <program>", name),
        Dndp::InitAdd { name, roll: None } => format!("init add {}", name),
        Dndp::InitAdd {
            name,
            roll: Some(r),
        } => format!("init add {} {}", name, r),
        Dndp::InitRemove { name } => format!("init remove {}", name),
        Dndp::InitStep => "init step".to_string(),
        Dndp::Display => "display".to_string(),
        Dndp::RollRun {
            roll,
            dc,
            otherwise,
            ..
        } => {
            let else_part: &str = if matches!(**otherwise, Dndp::Noop) {
                ""
            } else {
                " else <program>"
            };
            format!(
                "run <program> if {} clear {}{}",
                fmt_expr(roll),
                fmt_expr(dc),
                else_part
            )
        }
        Dndp::Sequence(_, _) => "sequence".to_string(),
    }
}

/// Fully parenthesised text for an expression, e.g. `(1d20 + hero.dex_mod)`.
fn fmt_expr(expr: &IntExpr) -> String {
    match expr {
        IntExpr::Literal(n) => n.to_string(),
        IntExpr::Add(a, b) => format!("({} + {})", fmt_expr(a), fmt_expr(b)),
        IntExpr::Sub(a, b) => format!("({} - {})", fmt_expr(a), fmt_expr(b)),
        IntExpr::Mult(a, b) => format!("({} * {})", fmt_expr(a), fmt_expr(b)),
        IntExpr::Roll(dice) => format!(
            "{}d{}",
            fmt_dice_part(&dice.count),
            fmt_dice_part(&dice.sides)
        ),
        IntExpr::Get(name, field) => format!("{}.{}", name, field),
    }
}

/// A dice count or side count: bare if simple, parenthesised if compound.
fn fmt_dice_part(expr: &IntExpr) -> String {
    match expr {
        IntExpr::Literal(_) | IntExpr::Get(_, _) => fmt_expr(expr),
        other => format!("({})", fmt_expr(other)),
    }
}

fn require(creatures: &HashMap<String, Creature>, name: &str) -> Result<()> {
    if creatures.contains_key(name) {
        Ok(())
    } else {
        Err(Error::CreatureNotFound(name.to_string()))
    }
}

/// Evaluate an expression. `creatures` is needed to resolve `Get`.
fn eval(rng: &mut StdRng, creatures: &HashMap<String, Creature>, expr: &IntExpr) -> Result<i64> {
    match expr {
        IntExpr::Literal(n) => Ok(*n),
        IntExpr::Add(a, b) => {
            let (a, b): (i64, i64) = (eval(rng, creatures, a)?, eval(rng, creatures, b)?);
            a.checked_add(b).ok_or(Error::Overflow)
        }
        IntExpr::Sub(a, b) => {
            let (a, b): (i64, i64) = (eval(rng, creatures, a)?, eval(rng, creatures, b)?);
            a.checked_sub(b).ok_or(Error::Overflow)
        }
        IntExpr::Mult(a, b) => {
            let (a, b): (i64, i64) = (eval(rng, creatures, a)?, eval(rng, creatures, b)?);
            a.checked_mul(b).ok_or(Error::Overflow)
        }
        IntExpr::Roll(dice) => roll(rng, creatures, dice),
        IntExpr::Get(name, field) => {
            let c: &Creature = creatures
                .get(name)
                .ok_or_else(|| Error::CreatureNotFound(name.clone()))?;
            let stored: &IntExpr = match field.to_lowercase().as_str() {
                "hp" => &c.hp,
                "max_hp" => &c.max_hp,
                "base_ac" => &c.base_ac,
                "ac" => &c.ac,
                "dex" => &c.dex,
                "str" => &c.str_,
                "int" => &c.int,
                "wis" => &c.wis,
                "con" => &c.con,
                "dex_mod" => &c.modifiers.dex,
                "str_mod" => &c.modifiers.str_,
                "int_mod" => &c.modifiers.int,
                "wis_mod" => &c.modifiers.wis,
                "con_mod" => &c.modifiers.con,
                _ => {
                    return Err(Error::UnknownField {
                        creature: name.clone(),
                        field: field.clone(),
                    })
                }
            };
            eval(rng, creatures, stored)
        }
    }
}

/// Roll-off for an initiative tie: each side rolls a d20, repeating until the
/// rolls differ. Returns true if the first side (the newcomer) wins.
fn roll_off(rng: &mut StdRng) -> Result<bool> {
    loop {
        let a: i64 = rng.gen_range(1..=20);
        let b: i64 = rng.gen_range(1..=20);
        match a.cmp(&b) {
            Ordering::Greater => return Ok(true),
            Ordering::Less => return Ok(false),
            Ordering::Equal => continue,
        }
    }
}

/// Evaluate count then sides, then roll and sum that many dice.
fn roll(
    rng: &mut StdRng,
    creatures: &HashMap<String, Creature>,
    dice: &DiceNotation,
) -> Result<i64> {
    let count: i64 = eval(rng, creatures, &dice.count)?;
    let sides: i64 = eval(rng, creatures, &dice.sides)?;

    if count < 0 || sides < 1 {
        return Err(Error::InvalidDice(dice.clone()));
    }
    let mut total: i64 = 0;
    for _ in 0..count {
        let r: i64 = rng.gen_range(1..=sides);
        total = total.checked_add(r).ok_or(Error::Overflow)?;
    }
    Ok(total)
}

/// Read a creature field (see `IntExpr::Get`).
fn get(
    rng: &mut StdRng,
    creatures: &HashMap<String, Creature>,
    name: &str,
    field: &str,
) -> Result<i64> {
    eval(
        rng,
        creatures,
        &IntExpr::Get(name.to_string(), field.to_string()),
    )
}

/// Mutable access to a creature field by name (same names as `IntExpr::Get`).
fn field_mut<'a>(c: &'a mut Creature, field: &str) -> Option<&'a mut IntExpr> {
    Some(match field.to_lowercase().as_str() {
        "hp" => &mut c.hp,
        "max_hp" => &mut c.max_hp,
        "base_ac" => &mut c.base_ac,
        "ac" => &mut c.ac,
        "dex" => &mut c.dex,
        "str" => &mut c.str_,
        "int" => &mut c.int,
        "wis" => &mut c.wis,
        "con" => &mut c.con,
        "dex_mod" => &mut c.modifiers.dex,
        "str_mod" => &mut c.modifiers.str_,
        "int_mod" => &mut c.modifiers.int,
        "wis_mod" => &mut c.modifiers.wis,
        "con_mod" => &mut c.modifiers.con,
        _ => return None,
    })
}

/// D&D-style ability modifier: floor((score - 10) / 2).
fn ability_modifier(score: i64) -> i64 {
    (score - 10).div_euclid(2)
}

/// Load a creature from a plain-text stat file with `key=value` lines.
/// Keys: hp, base_ac, dex, str, int, wis, con. Missing keys default to 10.
/// Blank lines and lines starting with `#` are ignored.
/// Each value is an amount expression (`14`, `2d8+4`, `goblin.hp`, ...) that
/// is evaluated once, here, and stored as a literal, so a rolled value like
/// `hp=2d8+4` stays fixed afterwards.
/// Ability modifiers are derived from the scores and stored separately in
/// `Creature::modifiers`. AC is not read from the file: it is base AC plus
/// dex modifier (see `Creature::new`).
fn load_creature(
    name: &str,
    path: &str,
    rng: &mut StdRng,
    creatures: &HashMap<String, Creature>,
) -> Result<Creature> {
    let fail = |reason: String| -> Error {
        Error::CreatureFile {
            path: path.to_string(),
            reason,
        }
    };

    let text: String = fs::read_to_string(path).map_err(|e: std::io::Error| fail(e.to_string()))?;
    let mut c: Creature = Creature::new(name, 10);

    for (i, line) in text.lines().enumerate() {
        let line: &str = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value): (&str, &str) = line
            .split_once('=')
            .ok_or_else(|| fail(format!("line {}: expected key=value", i + 1)))?;
        let expr: IntExpr = parse_amount(value.trim())
            .map_err(|reason| fail(format!("line {}: {}", i + 1, reason)))?;
        let value: IntExpr = IntExpr::Literal(eval(rng, creatures, &expr)?);
        match key.trim().to_lowercase().as_str() {
            "hp" => {
                c.hp = value.clone();
                c.max_hp = value;
            }
            "base_ac" => c.base_ac = value,
            "dex" => c.dex = value,
            "str" => c.str_ = value,
            "int" => c.int = value,
            "wis" => c.wis = value,
            "con" => c.con = value,
            other => return Err(fail(format!("line {}: unknown key {:?}", i + 1, other))),
        }
    }

    let no_creatures: HashMap<String, Creature> = HashMap::new();
    let mut modifier = |score: &IntExpr| -> Result<IntExpr> {
        let score: i64 = eval(rng, &no_creatures, score)?;
        Ok(IntExpr::Literal(ability_modifier(score)))
    };
    c.modifiers = Modifiers {
        dex: modifier(&c.dex)?,
        str_: modifier(&c.str_)?,
        int: modifier(&c.int)?,
        wis: modifier(&c.wis)?,
        con: modifier(&c.con)?,
    };
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(n: i64) -> IntExpr {
        IntExpr::Literal(n)
    }

    fn creatures(s: &mut Dndi) -> &mut HashMap<String, Creature> {
        let Dndi::Interpreter {
            creature_tracker, ..
        } = s;
        creature_tracker
    }

    fn stat(s: &mut Dndi, name: &str, field: &str) -> i64 {
        let Dndi::Interpreter {
            creature_tracker,
            rng_source,
            ..
        } = s;
        get(rng_source, creature_tracker, name, field).unwrap()
    }

    fn init(s: &Dndi) -> &InitTracker {
        let Dndi::Interpreter { init_tracker, .. } = s;
        init_tracker
    }

    fn state_with(names: &[&str]) -> Dndi {
        let mut s: Dndi = Dndi::with_seed(1, false);
        for n in names {
            creatures(&mut s).insert(n.to_string(), Creature::new(*n, 10));
        }
        s
    }

    fn init_add(s: &mut Dndi, name: &str, roll: Option<u32>) {
        s.interpret(&Dndp::InitAdd {
            name: name.into(),
            roll,
        })
        .unwrap();
    }

    fn order(s: &Dndi) -> Vec<&str> {
        init(s)
            .initiative
            .iter()
            .map(|e: &InitEntry| e.name.as_str())
            .collect()
    }

    #[test]
    fn initiative_is_sorted_high_to_low() {
        let mut s: Dndi = state_with(&["a", "b", "c"]);
        init_add(&mut s, "a", Some(5));
        init_add(&mut s, "b", Some(18));
        init_add(&mut s, "c", Some(11));
        assert_eq!(order(&s), ["b", "c", "a"]);
    }

    #[test]
    fn equal_rolls_are_broken_by_dex_modifier() {
        let mut s: Dndi = state_with(&["a", "b", "c"]);
        creatures(&mut s).get_mut("a").unwrap().modifiers.dex = lit(1);
        creatures(&mut s).get_mut("b").unwrap().modifiers.dex = lit(3);
        creatures(&mut s).get_mut("c").unwrap().modifiers.dex = lit(2);
        init_add(&mut s, "a", Some(10));
        init_add(&mut s, "b", Some(10));
        init_add(&mut s, "c", Some(10));
        assert_eq!(order(&s), ["b", "c", "a"]);
    }

    #[test]
    fn roll_rank_beats_dex_modifier() {
        let mut s: Dndi = state_with(&["a", "b"]);
        creatures(&mut s).get_mut("a").unwrap().modifiers.dex = lit(5);
        init_add(&mut s, "a", Some(10));
        init_add(&mut s, "b", Some(11));
        assert_eq!(order(&s), ["b", "a"]);
    }

    #[test]
    fn full_ties_are_settled_by_roll_off() {
        // Across many seeds, both outcomes occur and nobody is lost.
        let mut first_seen: std::collections::HashSet<String> = Default::default();
        for seed in 0..50 {
            let mut s: Dndi = Dndi::with_seed(seed, false);
            for n in ["a", "b"] {
                creatures(&mut s).insert(n.to_string(), Creature::new(n, 10));
            }
            init_add(&mut s, "a", Some(10));
            init_add(&mut s, "b", Some(10));
            assert_eq!(order(&s).len(), 2);
            first_seen.insert(order(&s)[0].to_string());
        }
        assert_eq!(first_seen.len(), 2);
    }

    #[test]
    fn three_way_tie_only_rolls_off_against_last_tied_entry() {
        // Whatever the seeds do, the first two tied entries never move
        // relative to each other, and the newcomer lands next to the last.
        for seed in 0..50 {
            let mut s: Dndi = Dndi::with_seed(seed, false);
            for n in ["a", "b", "c", "d"] {
                creatures(&mut s).insert(n.to_string(), Creature::new(n, 10));
            }
            init_add(&mut s, "d", Some(20)); // higher, stays first
            init_add(&mut s, "a", Some(10));
            init_add(&mut s, "b", Some(10));
            let before: Vec<String> = order(&s).iter().map(|x| x.to_string()).collect();
            init_add(&mut s, "c", Some(10));
            let o: Vec<&str> = order(&s);
            assert_eq!(o[0], "d");
            // Before: [d, x, y]. After: [d, x, c, y] or [d, x, y, c].
            let (x, y) = (before[1].as_str(), before[2].as_str());
            let ok: bool = o[1..] == [x, "c", y][..] || o[1..] == [x, y, "c"][..];
            assert!(ok, "seed {seed}: {before:?} -> {o:?}");
        }
    }

    #[test]
    fn missing_init_roll_uses_d20_plus_dex_mod() {
        let mut s: Dndi = state_with(&["a"]);
        creatures(&mut s).get_mut("a").unwrap().modifiers.dex = lit(2);
        init_add(&mut s, "a", None);
        let roll: i64 = init(&s).initiative[0].roll;
        assert!((3..=22).contains(&roll), "roll was {roll}");
    }

    #[test]
    fn ability_modifiers_floor_correctly() {
        assert_eq!(ability_modifier(10), 0);
        assert_eq!(ability_modifier(11), 0);
        assert_eq!(ability_modifier(20), 5);
        assert_eq!(ability_modifier(9), -1);
        assert_eq!(ability_modifier(8), -1);
        assert_eq!(ability_modifier(7), -2);
    }

    #[test]
    fn step_wraps_and_runs_program() {
        let mut s: Dndi = state_with(&["hero", "orc"]);
        init_add(&mut s, "hero", Some(20));
        init_add(&mut s, "orc", Some(10));
        s.interpret(&Dndp::CreatureProgram {
            name: "orc".into(),
            program: Box::new(Dndp::CreatureHurt {
                source: "orc".into(),
                target: "hero".into(),
                amount: lit(3),
            }),
        })
        .unwrap();

        s.interpret(&Dndp::InitStep).unwrap(); // hero, no program
        assert_eq!(init(&s).current(), Some("hero"));
        s.interpret(&Dndp::InitStep).unwrap(); // orc hits hero
        assert_eq!(stat(&mut s, "hero", "hp"), 7);
        s.interpret(&Dndp::InitStep).unwrap(); // wraps to hero
        assert_eq!(init(&s).current(), Some("hero"));
    }

    #[test]
    fn removing_current_creature_moves_on_correctly() {
        let mut s: Dndi = state_with(&["a", "b", "c"]);
        init_add(&mut s, "a", Some(3));
        init_add(&mut s, "b", Some(2));
        init_add(&mut s, "c", Some(1));
        s.interpret(&Dndp::InitStep).unwrap(); // a
        s.interpret(&Dndp::InitRemove { name: "a".into() }).unwrap();
        s.interpret(&Dndp::InitStep).unwrap();
        assert_eq!(init(&s).current(), Some("b"));
    }

    #[test]
    fn hp_can_go_negative_and_overflow_is_an_error() {
        let mut s: Dndi = state_with(&["a", "b"]);
        s.interpret(&Dndp::CreatureHurt {
            source: "a".into(),
            target: "b".into(),
            amount: lit(15),
        })
        .unwrap();
        assert_eq!(stat(&mut s, "b", "hp"), -5);

        let big: IntExpr = IntExpr::Mult(Box::new(lit(i64::MAX)), Box::new(lit(2)));
        let r: Result<()> = s.interpret(&Dndp::CreatureHeal {
            source: "a".into(),
            target: "b".into(),
            amount: big,
        });
        assert!(matches!(r, Err(Error::Overflow)));
    }

    #[test]
    fn bad_dice_are_rejected() {
        let mut rng: StdRng = StdRng::seed_from_u64(1);
        let dice: DiceNotation = DiceNotation::literal(1, 0);
        assert!(matches!(
            eval(&mut rng, &HashMap::new(), &IntExpr::Roll(dice)),
            Err(Error::InvalidDice(_))
        ));
    }

    #[test]
    fn dice_parts_can_be_expressions() {
        let mut rng: StdRng = StdRng::seed_from_u64(1);
        // (2+1)d1 + (4-1): three rolls of a 1-sided die, plus 3.
        let dice: DiceNotation = DiceNotation {
            count: Box::new(IntExpr::Add(Box::new(lit(2)), Box::new(lit(1)))),
            sides: Box::new(lit(1)),
        };
        let expr: IntExpr = IntExpr::Add(
            Box::new(IntExpr::Roll(dice)),
            Box::new(IntExpr::Sub(Box::new(lit(4)), Box::new(lit(1)))),
        );
        assert_eq!(eval(&mut rng, &HashMap::new(), &expr).unwrap(), 6);
    }

    #[test]
    fn dice_modifier_is_just_an_expression() {
        // Spacing around the operator makes no difference to the tree.
        for (a, b) in [
            ("2d8+3", "2d8 + 3"),
            ("d20-2", "d20 - 2"),
            ("2d6+d4*2", "2d6 + d4 * 2"),
        ] {
            assert_eq!(
                format!("{:?}", parse_amount(a).unwrap()),
                format!("{:?}", parse_amount(b).unwrap()),
                "{a} vs {b}"
            );
        }
        // And the tree is Add(Roll(2d8), Literal(3)), with no modifier field.
        match parse_amount("2d8+3").unwrap() {
            IntExpr::Add(a, b) => {
                assert!(matches!(*a, IntExpr::Roll(_)));
                assert!(matches!(*b, IntExpr::Literal(3)));
            }
            other => panic!("unexpected parse: {other:?}"),
        }
    }

    #[test]
    fn source_interpreter_executes_commands() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        // Give Hero enough maximum HP to receive healing
        creatures(&mut s).get_mut("hero").unwrap().max_hp = lit(30);

        let program = "
            # Setup initiative
            init add hero 20
            init add goblin 10

            # Start combat
            init step

            # Damage goblin
            creature hurt hero goblin 4

            # Heal hero
            creature heal hero hero 2
        ";

        s.interpret_source(program).unwrap();

        assert_eq!(init(&s).current(), Some("hero"));
        assert_eq!(stat(&mut s, "goblin", "hp"), 6);
        assert_eq!(stat(&mut s, "hero", "hp"), 12);
    }

    #[test]
    fn source_interpreter_reports_invalid_commands() {
        let mut s: Dndi = state_with(&["hero"]);

        let result = s.interpret_source("init add hero invalid");

        assert!(matches!(result, Err(Error::InvalidCommand { line: 1, .. })));
    }

    #[test]
    fn source_interpreter_ignores_comments_and_blank_lines() {
        let mut s: Dndi = state_with(&["hero"]);

        let program = "
            # This is a comment

            init add hero 15

            # Another comment
            init step
        ";

        s.interpret_source(program).unwrap();

        assert_eq!(init(&s).current(), Some("hero"));
    }

    #[test]
    fn source_interpreter_accepts_dice_damage() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        s.interpret_source("creature hurt hero goblin 2d1+3")
            .unwrap();

        // 2 rolls of a 1-sided die + 3 = 5 damage.
        assert_eq!(stat(&mut s, "goblin", "hp"), 5);
    }

    #[test]
    fn source_interpreter_accepts_dice_healing() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        // Give Hero enough maximum HP to actually receive  dat healing
        creatures(&mut s).get_mut("hero").unwrap().max_hp = lit(30);

        s.interpret_source("creature heal hero hero d1+2").unwrap();

        // One roll of a 1-sided die + 2 = 3 healing.
        assert_eq!(stat(&mut s, "hero", "hp"), 13);
    }

    #[test]
    fn dice_and_arithmetic_share_one_expression_syntax() {
        // d1 always rolls 1, so these are deterministic.
        let cases: [(&str, i64); 7] = [
            ("d1 + 3", 4),
            ("d1+3", 4),
            ("2d1 - 1", 1),
            ("3 + d1 + 2d1", 6),
            ("10 - d1 - d1", 8),
            ("-2 + 5", 3),
            ("7", 7),
        ];
        let mut rng: StdRng = StdRng::seed_from_u64(1);
        for (text, expected) in cases {
            let expr: IntExpr = parse_amount(text).unwrap();
            assert_eq!(
                eval(&mut rng, &HashMap::new(), &expr).unwrap(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn multiplication_respects_order_of_operations() {
        let cases: [(&str, i64); 9] = [
            ("2 + 3 * 4", 14),
            ("2 * 3 + 4", 10),
            ("10 - 2 * 3", 4),
            ("10 - 2 * 3 - 1", 3),
            ("2 * 3 + 4 * 5", 26),
            ("2 * 3 * 4", 24),
            ("2 * d1 + 1", 3),
            ("3d1 * 2", 6),
            ("-2 * 3", -6),
        ];
        let mut rng: StdRng = StdRng::seed_from_u64(1);
        for (text, expected) in cases {
            let expr: IntExpr = parse_amount(text).unwrap();
            assert_eq!(
                eval(&mut rng, &HashMap::new(), &expr).unwrap(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn product_binds_tighter_than_sum_in_the_tree() {
        // 1 + 2 * 3 => Add(1, Mult(2, 3)), not Mult(Add(1, 2), 3)
        match parse_amount("1 + 2 * 3").unwrap() {
            IntExpr::Add(a, b) => {
                assert!(matches!(*a, IntExpr::Literal(1)));
                assert!(matches!(*b, IntExpr::Mult(_, _)));
            }
            other => panic!("unexpected parse: {other:?}"),
        }
    }

    #[test]
    fn d3_plus_3_is_dice_plus_intexpr() {
        match parse_amount("d3 + 3").unwrap() {
            IntExpr::Add(a, b) => {
                assert!(matches!(*a, IntExpr::Roll(_)));
                assert!(matches!(*b, IntExpr::Literal(3)));
            }
            other => panic!("unexpected parse: {other:?}"),
        }
    }

    #[test]
    fn malformed_amounts_are_rejected() {
        for bad in [
            "", "d", "2d", "d0", "1+", "+", "2x3", "d3 +* 3", "2*", "*2", "2**3", "2*-3",
        ] {
            assert!(parse_amount(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn source_interpreter_accepts_spaced_expressions() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);
        s.interpret_source("creature hurt hero goblin d1 + 2 + 2d1 - 1")
            .unwrap();
        // 1 + 2 + 2 - 1 = 4 damage.
        assert_eq!(stat(&mut s, "goblin", "hp"), 6);
    }

    fn temp_dnd(tag: &str, contents: &str) -> String {
        let path =
            std::env::temp_dir().join(format!("dndi_test_{}_{}.dnd", std::process::id(), tag));
        fs::write(&path, contents).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn creature_program_inline_runs_on_its_turn() {
        let mut s: Dndi = state_with(&["hero", "orc"]);
        s.interpret_source(
            "
            init add hero 20
            init add orc 10
            creature program orc \"creature hurt orc hero 3\"
            init step
            init step
            ",
        )
        .unwrap();
        assert_eq!(stat(&mut s, "hero", "hp"), 7);
    }

    #[test]
    fn creature_program_file_runs_every_line_in_order() {
        let path = temp_dnd(
            "multi",
            "# orc's turn\ncreature hurt orc hero 1\n\ncreature hurt orc hero 2d1\n",
        );
        let mut s: Dndi = state_with(&["hero", "orc"]);
        s.interpret_source(&format!(
            "init add hero 20\ninit add orc 10\ncreature program orc \"{path}\"\ninit step\ninit step"
        ))
        .unwrap();
        fs::remove_file(&path).ok();
        assert_eq!(stat(&mut s, "hero", "hp"), 7);
    }

    #[test]
    fn creature_program_is_not_run_when_defined() {
        let mut s: Dndi = state_with(&["hero", "orc"]);
        s.interpret_source("creature program orc \"creature hurt orc hero 3\"")
            .unwrap();
        assert_eq!(stat(&mut s, "hero", "hp"), 10);
        assert!(creatures(&mut s)["orc"].program.is_some());
    }

    #[test]
    fn quotes_protect_spaces_and_hash_in_tokens() {
        assert_eq!(
            tokenize(r#"a "b # c" d # comment"#).unwrap(),
            ["a", "b # c", "d"]
        );
        assert_eq!(tokenize(r#"x "" y"#).unwrap(), ["x", "", "y"]);
        assert!(tokenize(r#"a "unterminated"#).is_err());
    }

    #[test]
    fn bad_programs_are_reported_where_they_are_defined() {
        let mut s: Dndi = state_with(&["orc"]);
        let r = s.interpret_source("\n creature program orc \"fly away\"");
        assert!(matches!(r, Err(Error::InvalidCommand { line: 2, .. })));

        let r = s.interpret_source("creature program orc \"/no/such/file.dnd\"");
        assert!(matches!(r, Err(Error::ProgramFile { .. })));

        // `display` is an ordinary instruction now, valid inside programs.
        s.interpret_source("creature program orc \"display\"")
            .unwrap();
    }

    #[test]
    fn program_file_cannot_include_itself_forever() {
        let path = std::env::temp_dir()
            .join(format!("dndi_test_{}_loop.dnd", std::process::id()))
            .to_string_lossy()
            .into_owned();
        fs::write(&path, format!("creature program orc \"{path}\"")).unwrap();
        let mut s: Dndi = state_with(&["orc"]);
        let r = s.interpret_source(&format!("creature program orc \"{path}\""));
        fs::remove_file(&path).ok();
        assert!(matches!(r, Err(Error::InvalidCommand { .. })));
    }

    #[test]
    fn run_if_roll_clear_builds_a_rollrun_node() {
        let tokens =
            tokenize(r#"run "init step" if d20 + 3 clear 10 + 2 else "init step""#).unwrap();
        match parse_command(&tokens, 1, 0).unwrap() {
            Dndp::RollRun {
                roll,
                dc,
                then,
                otherwise,
            } => {
                assert!(matches!(roll, IntExpr::Add(_, _)));
                assert!(matches!(dc, IntExpr::Add(_, _)));
                assert!(matches!(*then, Dndp::InitStep));
                assert!(matches!(*otherwise, Dndp::InitStep));
            }
            other => panic!("unexpected parse: {other:?}"),
        }

        // No else => otherwise is Noop.
        let tokens = tokenize(r#"run "init step" if d20 clear 5"#).unwrap();
        match parse_command(&tokens, 1, 0).unwrap() {
            Dndp::RollRun { otherwise, .. } => assert!(matches!(*otherwise, Dndp::Noop)),
            other => panic!("unexpected parse: {other:?}"),
        }
    }

    #[test]
    fn run_if_roll_clear_picks_a_branch() {
        // d20 is always >= 1 and never >= 21.
        let mut s: Dndi = state_with(&["a", "b"]);
        s.interpret_source(
            r#"
            run "creature hurt a b 5" if d20 clear 1
            run "creature hurt a b 100" if d20 clear 21
            run "creature hurt a b 100" if d20 clear 10 + 11 else "creature hurt a b 2"
            run "creature hurt a b 100" if d20 clear 2 * 10 + 1 else "creature hurt a b 1"
            run "creature hurt a b 1" if d20 clear 1 else "creature hurt a b 100"
            run "creature hurt a b 1" if d1 + 20 clear 21 else "creature hurt a b 100"
            run "creature hurt a b 100" if 2d1 + 1 clear 4 else "creature hurt a b 1"
            "#,
        )
        .unwrap();
        // 10 - 5 - 2 - 1 - 1 - 1 - 1
        assert_eq!(stat(&mut s, "b", "hp"), -1);
    }

    #[test]
    fn run_works_inside_a_creature_program() {
        let path = temp_dnd("run", "run \"creature hurt a b 4\" if d20 clear 1\n");
        let mut s: Dndi = state_with(&["a", "b"]);
        s.interpret_source(&format!(
            "init add a 5\ncreature program a \"{path}\"\ninit step"
        ))
        .unwrap();
        fs::remove_file(&path).ok();
        assert_eq!(stat(&mut s, "b", "hp"), 6);
    }

    #[test]
    fn malformed_run_commands_are_rejected() {
        let mut s: Dndi = state_with(&["a", "b"]);
        for bad in [
            r#"run "init step" if d20 clear"#,
            r#"run "init step" if d20 clear else "init step""#,
            r#"run "init step" if d20 clear 5 else"#,
            r#"run "nonsense" if d20 clear 5"#,
            r#"run "init step" if d20 5"#,
            r#"run "init step" if clear 5"#,
            r#"run "init step""#,
        ] {
            let r = s.interpret_source(bad);
            assert!(
                matches!(r, Err(Error::InvalidCommand { line: 1, .. })),
                "{bad}: {r:?}"
            );
        }
    }

    #[test]
    fn stat_references_parse_and_evaluate() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);
        creatures(&mut s).get_mut("hero").unwrap().modifiers.str_ = lit(3);
        creatures(&mut s).get_mut("goblin").unwrap().hp = lit(10);

        match parse_amount("hero.str_mod + 1").unwrap() {
            IntExpr::Add(a, _) => assert!(matches!(*a, IntExpr::Get(_, _))),
            other => panic!("unexpected parse: {other:?}"),
        }
        // Hurt for hero.str_mod + 1 = 4, then for goblin.hp (now 6) = 6.
        s.interpret_source(
            "creature hurt hero goblin hero.str_mod + 1\ncreature hurt hero goblin goblin.hp",
        )
        .unwrap();
        assert_eq!(stat(&mut s, "goblin", "hp"), 0);
    }

    #[test]
    fn unknown_creature_or_field_in_a_stat_reference_is_an_error() {
        let mut s: Dndi = state_with(&["hero"]);
        let r = s.interpret_source("creature hurt hero hero nobody.hp");
        assert!(matches!(r, Err(Error::CreatureNotFound(_))));
        let r = s.interpret_source("creature hurt hero hero hero.charisma");
        assert!(matches!(r, Err(Error::UnknownField { .. })));
        assert!(parse_amount("hero.").is_err());
    }

    #[test]
    fn stat_file_values_are_expressions_evaluated_once() {
        let path = std::env::temp_dir()
            .join(format!("dndi_test_{}_stats.txt", std::process::id()))
            .to_string_lossy()
            .into_owned();
        fs::write(&path, "hp = 2d1 + 8\ndex = 10 + 4\ncon=12\n").unwrap();
        let mut s: Dndi = state_with(&[]);
        s.interpret_source(&format!("creature create orc {path}"))
            .unwrap();
        fs::remove_file(&path).ok();
        assert_eq!(stat(&mut s, "orc", "hp"), 10);
        assert_eq!(stat(&mut s, "orc", "max_hp"), 10);
        assert_eq!(stat(&mut s, "orc", "dex"), 14);
        assert_eq!(stat(&mut s, "orc", "dex_mod"), 2);
        assert_eq!(stat(&mut s, "orc", "con_mod"), 1);
    }

    #[test]
    fn ac_is_base_ac_plus_dex_mod_and_base_ac_comes_from_the_file() {
        let path = std::env::temp_dir()
            .join(format!("dndi_test_{}_ac.txt", std::process::id()))
            .to_string_lossy()
            .into_owned();
        fs::write(&path, "hp=7\nbase_ac = 12 + 3\ndex = 14\n").unwrap();
        let mut s: Dndi = state_with(&["hero"]);
        s.interpret_source(&format!("creature create orc {path}"))
            .unwrap();
        fs::remove_file(&path).ok();

        // Defaults: base 10, dex mod 0.
        assert_eq!(stat(&mut s, "hero", "base_ac"), 10);
        assert_eq!(stat(&mut s, "hero", "ac"), 10);
        // From the file: base 15, dex 14 => +2.
        assert_eq!(stat(&mut s, "orc", "base_ac"), 15);
        assert_eq!(stat(&mut s, "orc", "dex_mod"), 2);
        assert_eq!(stat(&mut s, "orc", "ac"), 17);

        let out = s.format_state().unwrap();
        assert!(
            out.contains("AC:  10 (base 10)") && out.contains("AC:  17 (base 15)"),
            "{out}"
        );
    }

    #[test]
    fn ac_follows_changes_to_base_ac_or_dex_mod() {
        let mut s: Dndi = state_with(&["hero"]);
        creatures(&mut s).get_mut("hero").unwrap().base_ac = lit(12);
        creatures(&mut s).get_mut("hero").unwrap().modifiers.dex = lit(3);
        assert_eq!(stat(&mut s, "hero", "ac"), 15);
        creatures(&mut s).get_mut("hero").unwrap().modifiers.dex = lit(-1);
        assert_eq!(stat(&mut s, "hero", "ac"), 11);
    }

    #[test]
    fn ac_cannot_be_set_directly_in_a_stat_file() {
        let path = std::env::temp_dir()
            .join(format!("dndi_test_{}_ac_key.txt", std::process::id()))
            .to_string_lossy()
            .into_owned();
        fs::write(&path, "ac=18\n").unwrap();
        let mut s: Dndi = state_with(&[]);
        let r = s.interpret_source(&format!("creature create orc {path}"));
        fs::remove_file(&path).ok();
        assert!(matches!(r, Err(Error::CreatureFile { .. })));
    }

    #[test]
    fn ac_can_be_used_as_a_dc() {
        let mut s: Dndi = state_with(&["hero", "orc"]);
        creatures(&mut s).get_mut("orc").unwrap().ac = lit(21); // d20 can't clear it
        s.interpret_source(
            r#"
            run "creature hurt hero orc 5" if d20 clear orc.ac else "creature hurt hero orc 1"
            run "creature hurt orc hero 5" if d20 + 20 clear hero.ac
            "#,
        )
        .unwrap();
        assert_eq!(stat(&mut s, "orc", "hp"), 9);
        assert_eq!(stat(&mut s, "hero", "hp"), 5);
    }

    #[test]
    fn describe_prints_instructions_in_source_like_form() {
        let cases = [
            (
                "creature hurt hero goblin d3 + 3",
                "creature hurt hero goblin (1d3 + 3)",
            ),
            (
                "creature heal a b 2d6 * 2 - hero.str_mod",
                "creature heal a b ((2d6 * 2) - hero.str_mod)",
            ),
            (
                "creature edit orc hp 2d6 + 1",
                "creature edit orc hp (2d6 + 1)",
            ),
            ("init add orc", "init add orc"),
            ("init add orc 12", "init add orc 12"),
            ("init step", "init step"),
            (
                "creature program orc \"init step\"",
                "creature program orc <program>",
            ),
            (
                "run \"init step\" if d20 + 3 clear 15",
                "run <program> if (1d20 + 3) clear 15",
            ),
            (
                "run \"init step\" if d20 clear 15 else \"init step\"",
                "run <program> if 1d20 clear 15 else <program>",
            ),
        ];
        for (src, expected) in cases {
            let tokens = tokenize(src).unwrap();
            let cmd = parse_command(&tokens, 1, 0).unwrap();
            assert_eq!(describe(&cmd), expected, "{src}");
        }
    }

    #[test]
    fn debug_mode_does_not_change_behaviour() {
        let program = "
            init add hero 20
            init add orc 10
            creature program orc \"creature hurt orc hero 3\"
            init step
            init step
        ";
        let mut plain: Dndi = Dndi::with_seed(7, false);
        let mut debug: Dndi = Dndi::with_seed(7, true);
        for s in [&mut plain, &mut debug] {
            for n in ["hero", "orc"] {
                creatures(s).insert(n.to_string(), Creature::new(n, 10));
            }
            s.interpret_source(program).unwrap();
        }
        assert_eq!(stat(&mut plain, "hero", "hp"), 7);
        assert_eq!(stat(&mut debug, "hero", "hp"), 7);
        assert_eq!(order(&plain), order(&debug));
    }

    #[test]
    fn creature_edit_stores_the_evaluated_literal() {
        let mut s: Dndi = state_with(&["hero", "orc"]);
        // Dice are rolled once; the field holds a plain number afterwards.
        s.interpret_source("creature edit hero hp 2d1 + 3").unwrap();
        assert!(matches!(creatures(&mut s)["hero"].hp, IntExpr::Literal(5)));
        assert_eq!(stat(&mut s, "hero", "hp"), 5);
        // max_hp is a separate field and is untouched.
        assert_eq!(stat(&mut s, "hero", "max_hp"), 10);

        // The expression may read the creature being edited, and others.
        s.interpret_source("creature edit hero hp hero.hp * 2\ncreature edit orc con hero.hp + 1")
            .unwrap();
        assert_eq!(stat(&mut s, "hero", "hp"), 10);
        assert!(matches!(creatures(&mut s)["orc"].con, IntExpr::Literal(11)));
    }

    #[test]
    fn creature_edit_works_on_every_readable_field() {
        let mut s: Dndi = state_with(&["a"]);
        let fields = [
            "hp", "max_hp", "base_ac", "ac", "dex", "str", "int", "wis", "con", "dex_mod",
            "str_mod", "int_mod", "wis_mod", "con_mod",
        ];
        for (i, f) in fields.iter().enumerate() {
            s.interpret_source(&format!("creature edit a {} {}", f.to_uppercase(), 100 + i))
                .unwrap();
            assert_eq!(stat(&mut s, "a", f), 100 + i as i64, "{f}");
        }
    }

    #[test]
    fn editing_ac_replaces_the_derived_expression_with_a_literal() {
        let mut s: Dndi = state_with(&["a"]);
        s.interpret_source("creature edit a ac 18").unwrap();
        // No longer follows base_ac / dex_mod.
        s.interpret_source("creature edit a base_ac 1\ncreature edit a dex_mod 5")
            .unwrap();
        assert_eq!(stat(&mut s, "a", "ac"), 18);
    }

    #[test]
    fn creature_edit_errors() {
        let mut s: Dndi = state_with(&["a"]);
        let r = s.interpret_source("creature edit nobody hp 5");
        assert!(matches!(r, Err(Error::CreatureNotFound(_))));
        let r = s.interpret_source("creature edit a charisma 5");
        assert!(matches!(r, Err(Error::UnknownField { .. })));
        for bad in [
            "creature edit a hp",
            "creature edit a",
            "creature edit a hp 2d",
        ] {
            let r = s.interpret_source(bad);
            assert!(
                matches!(r, Err(Error::InvalidCommand { line: 1, .. })),
                "{bad}: {r:?}"
            );
        }
        // A failed edit leaves the field alone.
        assert_eq!(stat(&mut s, "a", "hp"), 10);
    }

    #[test]
    fn creature_edit_works_inside_programs() {
        let mut s: Dndi = state_with(&["a", "b"]);
        s.interpret_source("init add a 5\ncreature program a \"creature edit b hp 3\"\ninit step")
            .unwrap();
        assert_eq!(stat(&mut s, "b", "hp"), 3);
    }

    #[test]
    fn chained_init_steps_do_not_grow_the_stack() {
        // `a`'s program: while a.hp >= 1 { hurt a by 1; init step }. With `a`
        // alone in initiative every step comes straight back to `a`. A
        // recursive interpreter would overflow the (2 MB) test-thread stack
        // long before 300,000 iterations.
        let mut s: Dndi = state_with(&["hero", "a"]);
        let body: Dndp = Dndp::Sequence(
            Box::new(Dndp::CreatureHurt {
                source: "hero".into(),
                target: "a".into(),
                amount: lit(1),
            }),
            Box::new(Dndp::InitStep),
        );
        s.interpret(&Dndp::CreatureProgram {
            name: "a".into(),
            program: Box::new(Dndp::RollRun {
                roll: IntExpr::Get("a".into(), "hp".into()),
                dc: lit(1),
                then: Box::new(body),
                otherwise: Box::new(Dndp::Noop),
            }),
        })
        .unwrap();
        creatures(&mut s).get_mut("a").unwrap().hp = lit(300_000);
        init_add(&mut s, "a", Some(10));
        s.interpret(&Dndp::InitStep).unwrap();
        assert_eq!(stat(&mut s, "a", "hp"), 0);
    }

    #[test]
    fn a_step_that_is_not_last_still_returns_to_the_rest_of_the_sequence() {
        // Sequence(init step, hurt): the stepped program runs to completion,
        // then the hurt happens, exactly as before.
        let mut s: Dndi = state_with(&["hero", "orc"]);
        init_add(&mut s, "orc", Some(10));
        s.interpret(&Dndp::CreatureProgram {
            name: "orc".into(),
            program: Box::new(Dndp::CreatureEdit {
                name: "hero".into(),
                field: "hp".into(),
                value: lit(100),
            }),
        })
        .unwrap();
        s.interpret(&Dndp::Sequence(
            Box::new(Dndp::InitStep),
            Box::new(Dndp::CreatureHurt {
                source: "orc".into(),
                target: "hero".into(),
                amount: lit(1),
            }),
        ))
        .unwrap();
        assert_eq!(stat(&mut s, "hero", "hp"), 99);
    }

    #[test]
    fn display_is_an_ordinary_instruction() {
        let tokens = tokenize("display").unwrap();
        assert!(matches!(
            parse_command(&tokens, 1, 0).unwrap(),
            Dndp::Display
        ));
        assert_eq!(describe(&Dndp::Display), "display");
        // `display extra` is still malformed.
        let tokens = tokenize("display now").unwrap();
        assert!(parse_command(&tokens, 1, 0).is_err());

        // Runs at top level, inside a stored program, and in a run branch.
        let mut s: Dndi = state_with(&["hero", "orc"]);
        s.interpret_source(
            "display
            init add orc 10
            creature program orc \"display\"
            init step
            run \"display\" if d20 clear 1",
        )
        .unwrap();
    }

    #[test]
    fn source_interpreter_rejects_invalid_dice() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        let result = s.interpret_source("creature hurt hero goblin 2d0+3");

        assert!(matches!(result, Err(Error::InvalidCommand { line: 1, .. })));
    }

    #[test]
    fn state_display_contains_creatures_and_initiative() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        init_add(&mut s, "hero", Some(20));
        init_add(&mut s, "goblin", Some(10));

        s.interpret(&Dndp::InitStep).unwrap();

        let output = s.format_state().unwrap();

        assert!(output.contains("hero"));
        assert!(output.contains("goblin"));
        assert!(output.contains("HP:"));
        assert!(output.contains("INITIATIVE"));
        assert!(output.contains("CURRENT TURN"));
        assert!(output.contains("(20)"));
    }

    #[test]
    fn healing_cannot_exceed_max_hp() {
        let mut s: Dndi = state_with(&["hero"]);

        creatures(&mut s).get_mut("hero").unwrap().hp = lit(28);

        s.interpret(&Dndp::CreatureHeal {
            source: "hero".into(),
            target: "hero".into(),
            amount: IntExpr::Literal(10),
        })
        .unwrap();

        assert_eq!(stat(&mut s, "hero", "hp"), 10);
        assert_eq!(stat(&mut s, "hero", "max_hp"), 10);
    }
}
