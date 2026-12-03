use std::collections::HashMap;
use std::fs;

use rand::{Rng, SeedableRng, rngs::StdRng};

use crate::lang::{Creature, DiceNotation, Dndp, IntExpr, Modifiers};

#[derive(Debug)]
pub enum Error {
    CreatureNotFound(String),
    CreatureExists(String),
    AlreadyInInitiative(String),
    NotInInitiative(String),
    EmptyInitiative,
    Overflow,
    InvalidDice(DiceNotation),
    CreatureFile { path: String, reason: String },

    InvalidCommand {
        line: usize,
        reason: String,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct InitEntry {
    pub name: String,
    pub roll: i64,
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

    /// Insert keeping the list sorted high-to-low. Ties go after existing
    /// entries. The current turn keeps pointing at the same creature.
    fn insert(&mut self, entry: InitEntry) {
        let idx: usize = self
            .initiative
            .iter()
            .position(|e: &InitEntry| e.roll < entry.roll)
            .unwrap_or(self.initiative.len());
        self.initiative.insert(idx, entry);
        if let Some(t) = self.turn {
            if idx <= t {
                self.turn = Some(t + 1);
            }
        }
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
    },
}

impl Dndi {
    // Interpret DND Lang source code directly
    // Each line is treated as an individual command
    // Commands are split by whitespace and executed immediately
    // Then Lines beginning with # are comments
    // Pretty Lowkey version of a parser, might want to seperate this if this
    // program every gets to advanced

    pub fn interpret_source(&mut self, source: &str) -> Result<()> {
        for (line_index, raw_line) in source.lines().enumerate() {
            let line_number = line_index + 1;

            // Remove comments
            let line = raw_line
                .split('#')
                .next()
                .unwrap_or("")
                .trim();

            // Ignore blank lines
            if line.is_empty() {
                continue;
            }

            // Split the command into tokens
            let tokens: Vec<&str> = line.split_whitespace().collect();

            // Display is handled directly because it doesn't modify game state
            if tokens.as_slice() == ["display"] {
                println!("{}", self.format_state());
                continue;
            }

            // Interpret the command
            let command = match tokens.as_slice() {

                // creature create NAME FILE
                ["creature", "create", name, file] => {
                    Dndp::CreatureCreate {
                        name: (*name).to_string(),
                        file: (*file).to_string(),
                    }
                }

                // creature destroy NAME
                ["creature", "destroy", name] => {
                    Dndp::CreatureDestroy {
                        name: (*name).to_string(),
                    }
                }

                // creature hurt SOURCE TARGET AMOUNT
                // uses parse_amount
                ["creature", "hurt", source, target, amount] => {
                    let amount = parse_amount(amount).map_err(|reason| {
                        Error::InvalidCommand {
                            line: line_number,
                            reason,
                        }
                    })?;

                    Dndp::CreatureHurt {
                        source: (*source).to_string(),
                        target: (*target).to_string(),
                        amount,
                    }
                }

                // creature heal SOURCE TARGET AMOUNT
                // uses parse_amount
                ["creature", "heal", source, target, amount] => {
                    let amount = parse_amount(amount).map_err(|reason| {
                        Error::InvalidCommand {
                            line: line_number,
                            reason,
                        }
                    })?;

                    Dndp::CreatureHeal {
                        source: (*source).to_string(),
                        target: (*target).to_string(),
                        amount,
                    }
                }

                // init add NAME
                ["init", "add", name] => {
                    Dndp::InitAdd {
                        name: (*name).to_string(),
                        roll: None,
                    }
                }

                // init add NAME ROLL
                ["init", "add", name, roll] => {
                    let roll = roll.parse::<u32>().map_err(|_| {
                        Error::InvalidCommand {
                            line: line_number,
                            reason: format!(
                                "Expected integer initiative roll, found '{}'",
                                roll
                            ),
                        }
                    })?;

                    Dndp::InitAdd {
                        name: (*name).to_string(),
                        roll: Some(roll),
                    }
                }

                // init remove NAME
                ["init", "remove", name] => {
                    Dndp::InitRemove {
                        name: (*name).to_string(),
                    }
                }

                // init step
                ["init", "step"] => {
                    Dndp::InitStep
                }

                // Invalid command
                _ => {
                    return Err(Error::InvalidCommand {
                        line: line_number,
                        reason: format!(
                            "Unknown or malformed command: '{}'",
                            line
                        ),
                    });
                }
            };

            // Immediately execute the constructed instruction.
            self.interpret(&command)?;
        }

        Ok(())
    }
    
    pub fn new() -> Self {
        Self::with_rng(StdRng::from_entropy())
    }

    /// Deterministic dice, for tests and replays.
    pub fn with_seed(seed: u64) -> Self {
        Self::with_rng(StdRng::seed_from_u64(seed))
    }

    fn with_rng(rng_source: StdRng) -> Self {
        Dndi::Interpreter {
            creature_tracker: HashMap::new(),
            rng_source,
            init_tracker: InitTracker::default(),
        }
    }

    // format the game state for display : ) 
    pub fn format_state(&self) -> String {
        let Dndi::Interpreter {
            creature_tracker,
            init_tracker,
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
            let creature = &creature_tracker[name];

            let status = if creature.hp <= 0 {
                " [DEFEATED]"
            } else {
                ""
            };

            output.push_str(&format!(
                "  {}{}\n",
                creature.name,
                status
            ));

            output.push_str(&format!(
                "    HP:  {}/{}\n",
                creature.hp,
                creature.max_hp
            ));

            output.push_str(&format!(
                "    DEX: {} ({:+})\n",
                creature.dex,
                creature.modifiers.dex
            ));

            output.push_str(&format!(
                "    STR: {} ({:+})\n",
                creature.str_,
                creature.modifiers.str_
            ));

            output.push_str(&format!(
                "    INT: {} ({:+})\n",
                creature.int,
                creature.modifiers.int
            ));

            output.push_str(&format!(
                "    WIS: {} ({:+})\n",
                creature.wis,
                creature.modifiers.wis
            ));

            output.push_str(&format!(
                "    CON: {} ({:+})\n\n",
                creature.con,
                creature.modifiers.con
            ));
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

        output
    }

    pub fn interpret(&mut self, prog: &Dndp) -> Result<()> {
        let Dndi::Interpreter {
            creature_tracker,
            rng_source,
            init_tracker,
        } = &mut *self;

        match prog {
            Dndp::Noop => Ok(()),

            Dndp::CreatureCreate { name, file } => {
                if creature_tracker.contains_key(name) {
                    return Err(Error::CreatureExists(name.clone()));
                }
                let creature: Creature = load_creature(name, file)?;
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
                let n: i64 = eval(rng_source, amount)?;
                let c: &mut Creature = creature_tracker.get_mut(target).expect("checked above");
                c.hp = c.hp.checked_sub(n).ok_or(Error::Overflow)?;
                Ok(())
            }

            Dndp::CreatureHeal {
                source,
                target,
                amount,
            } => {
                require(creature_tracker, source)?;
                require(creature_tracker, target)?;
                let n: i64 = eval(rng_source, amount)?;
                let c: &mut Creature = creature_tracker.get_mut(target).expect("checked above");
                let new_hp = c.hp.checked_add(n).ok_or(Error::Overflow)?;
                c.hp = new_hp.min(c.max_hp);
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
                let initiative_roll: i64 = match given_roll {
                    Some(r) => i64::from(*r),
                    None => {
                        let dex_mod: i64 = creature_tracker
                            .get(name)
                            .expect("checked above")
                            .modifiers
                            .dex;
                        let dice: DiceNotation = DiceNotation::literal(1, 20, dex_mod);
                        roll(rng_source, &dice)?
                    }
                };
                init_tracker.insert(InitEntry {
                    name: name.clone(),
                    roll: initiative_roll,
                });
                Ok(())
            }

            Dndp::InitRemove { name } => {
                let idx: usize = init_tracker
                    .position(name)
                    .ok_or_else(|| Error::NotInInitiative(name.clone()))?;
                init_tracker.remove(idx);
                Ok(())
            }

            Dndp::InitStep => {
                let name: String = init_tracker.step()?;
                let program: Option<Box<Dndp>> = creature_tracker
                    .get(&name)
                    .and_then(|c: &Creature| c.program.clone());
                match program {
                    Some(program) => self.interpret(&program),
                    None => Ok(()),
                }
            }

            Dndp::RollRun {
                dice,
                dc,
                then,
                otherwise,
            } => {
                let total: i64 = roll(rng_source, dice)?;
                let dc_value: i64 = eval(rng_source, dc)?;
                if total >= dc_value {
                    self.interpret(then)
                } else {
                    self.interpret(otherwise)
                }
            }

            Dndp::Sequence(a, b) => {
                self.interpret(a)?;
                self.interpret(b)
            }
        }
    }
}

// ---- helpers ---------------------------------------------------------

// Parsin' and dice express type shi
// examps:
// 5
// 2d6
// d20
// 2d6+3
// 1d8-2

fn parse_amount(token: &str) -> std::result::Result<IntExpr, String> {
    // Check if its an int
    if let Ok(value) = token.parse::<i64>() {
        return Ok(IntExpr::Literal(value));
    }

    // Find the D seperating parts
    let d_index = token
        .find('d')
        .or_else(|| token.find('D'))
        .ok_or_else(|| format!("Invalid damage expression: {}", token))?;

    let count_text = &token[..d_index];
    let dice_text = &token[d_index + 1..];

    // A missing count means one die
    let count = if count_text.is_empty() {
        1
    } else {
        count_text
            .parse::<i64>()
            .map_err(|_| format!("Invalid dice count: {}", count_text))?
    };

    if count < 0 {
        return Err("Dice count cannot be negative".to_string());
    }

    // Check if theres a modi
    let modifier_index = dice_text
        .char_indices()
        .find(|(index, ch)| {
            *index > 0 && (*ch == '+' || *ch == '-')
        })
        .map(|(index, _)| index);

    let (sides_text, modifier) = match modifier_index {
        Some(index) => {
            let sides = &dice_text[..index];
            let modifier_text = &dice_text[index..];

            let modifier = modifier_text
                .parse::<i64>()
                .map_err(|_| format!("Invalid dice modifier: {}", modifier_text))?;

            (sides, modifier)
        }
        None => (dice_text, 0),
    };

    let sides = sides_text
        .parse::<i64>()
        .map_err(|_| format!("Invalid dice sides: {}", sides_text))?;

    if sides < 1 {
        return Err("Dice must have at least one side".to_string());
    }

    Ok(IntExpr::Roll(DiceNotation::literal(
        count,
        sides,
        modifier,
    )))
}


fn require(creatures: &HashMap<String, Creature>, name: &str) -> Result<()> {
    if creatures.contains_key(name) {
        Ok(())
    } else {
        Err(Error::CreatureNotFound(name.to_string()))
    }
}

fn eval(rng: &mut StdRng, expr: &IntExpr) -> Result<i64> {
    match expr {
        IntExpr::Literal(n) => Ok(*n),
        IntExpr::Add(a, b) => {
            let (a, b): (i64, i64) = (eval(rng, a)?, eval(rng, b)?);
            a.checked_add(b).ok_or(Error::Overflow)
        }
        IntExpr::Sub(a, b) => {
            let (a, b): (i64, i64) = (eval(rng, a)?, eval(rng, b)?);
            a.checked_sub(b).ok_or(Error::Overflow)
        }
        IntExpr::Mult(a, b) => {
            let (a, b): (i64, i64) = (eval(rng, a)?, eval(rng, b)?);
            a.checked_mul(b).ok_or(Error::Overflow)
        }
        IntExpr::Roll(dice) => roll(rng, dice),
    }
}

/// Evaluate count, sides and modifier (in that order), then roll.
fn roll(rng: &mut StdRng, dice: &DiceNotation) -> Result<i64> {
    let count: i64 = eval(rng, &dice.count)?;
    let sides: i64 = eval(rng, &dice.sides)?;
    let modifier: i64 = eval(rng, &dice.modifier)?;

    if count < 0 || sides < 1 {
        return Err(Error::InvalidDice(dice.clone()));
    }
    let mut total: i64 = modifier;
    for _ in 0..count {
        let r: i64 = rng.gen_range(1..=sides);
        total = total.checked_add(r).ok_or(Error::Overflow)?;
    }
    Ok(total)
}

/// D&D-style ability modifier: floor((score - 10) / 2).
fn ability_modifier(score: i64) -> i64 {
    (score - 10).div_euclid(2)
}

/// Load a creature from a plain-text stat file with `key=value` lines.
/// Keys: hp, dex, str, int, wis, con. Missing keys default to 10.
/// Blank lines and lines starting with `#` are ignored.
/// Ability modifiers are derived from the scores and stored separately in
/// `Creature::modifiers`.
fn load_creature(name: &str, path: &str) -> Result<Creature> {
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
        let value: i64 = value
            .trim()
            .parse()
            .map_err(|_| fail(format!("line {}: bad number {:?}", i + 1, value.trim())))?;
        match key.trim().to_lowercase().as_str() {
            "hp" => {
                c.hp = value;
                c.max_hp = value;
            },
            "dex" => c.dex = value,
            "str" => c.str_ = value,
            "int" => c.int = value,
            "wis" => c.wis = value,
            "con" => c.con = value,
            other => return Err(fail(format!("line {}: unknown key {:?}", i + 1, other))),
        }
    }

    c.modifiers = Modifiers {
        dex: ability_modifier(c.dex),
        str_: ability_modifier(c.str_),
        int: ability_modifier(c.int),
        wis: ability_modifier(c.wis),
        con: ability_modifier(c.con),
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

    fn init(s: &Dndi) -> &InitTracker {
        let Dndi::Interpreter { init_tracker, .. } = s;
        init_tracker
    }

    fn state_with(names: &[&str]) -> Dndi {
        let mut s: Dndi = Dndi::with_seed(1);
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
    fn missing_init_roll_uses_d20_plus_dex_mod() {
        let mut s: Dndi = state_with(&["a"]);
        creatures(&mut s).get_mut("a").unwrap().modifiers.dex = 2;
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
        assert_eq!(creatures(&mut s)["hero"].hp, 7);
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
        assert_eq!(creatures(&mut s)["b"].hp, -5);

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
        let dice: DiceNotation = DiceNotation::literal(1, 0, 0);
        assert!(matches!(
            eval(&mut rng, &IntExpr::Roll(dice)),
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
            modifier: Box::new(IntExpr::Sub(Box::new(lit(4)), Box::new(lit(1)))),
        };
        assert_eq!(roll(&mut rng, &dice).unwrap(), 6);
    }

    #[test]
    fn source_interpreter_executes_commands() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        // Give Hero enough maximum HP to receive healing
        creatures(&mut s).get_mut("hero").unwrap().max_hp = 30;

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
        assert_eq!(creatures(&mut s)["goblin"].hp, 6);
        assert_eq!(creatures(&mut s)["hero"].hp, 12);
    }

    #[test]
    fn source_interpreter_reports_invalid_commands() {
        let mut s: Dndi = state_with(&["hero"]);

        let result = s.interpret_source(
            "init add hero invalid"
        );

        assert!(matches!(
            result,
            Err(Error::InvalidCommand { line: 1, .. })
        ));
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

        s.interpret_source(
            "creature hurt hero goblin 2d1+3"
        ).unwrap();

        // 2 rolls of a 1-sided die + 3 = 5 damage.
        assert_eq!(creatures(&mut s)["goblin"].hp, 5);
    }

    #[test]
    fn source_interpreter_accepts_dice_healing() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        // Give Hero enough maximum HP to actually receive  dat healing
        creatures(&mut s).get_mut("hero").unwrap().max_hp = 30;

        s.interpret_source(
            "creature heal hero hero d1+2"
        ).unwrap();

        // One roll of a 1-sided die + 2 = 3 healing.
        assert_eq!(creatures(&mut s)["hero"].hp, 13);
    }

    #[test]
    fn source_interpreter_rejects_invalid_dice() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        let result = s.interpret_source(
            "creature hurt hero goblin 2d0+3"
        );

        assert!(matches!(
            result,
            Err(Error::InvalidCommand { line: 1, .. })
        ));
    }

    #[test]
    fn state_display_contains_creatures_and_initiative() {
        let mut s: Dndi = state_with(&["hero", "goblin"]);

        init_add(&mut s, "hero", Some(20));
        init_add(&mut s, "goblin", Some(10));

        s.interpret(&Dndp::InitStep).unwrap();

        let output = s.format_state();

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

        creatures(&mut s).get_mut("hero").unwrap().hp = 28;

        s.interpret(&Dndp::CreatureHeal {
            source: "hero".into(),
            target: "hero".into(),
            amount: IntExpr::Literal(10),
        }).unwrap();

        assert_eq!(creatures(&mut s)["hero"].hp, 10);
        assert_eq!(creatures(&mut s)["hero"].max_hp, 10);
    }
}
