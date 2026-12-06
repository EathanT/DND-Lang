#[derive(Debug, Clone)]
pub enum IntExpr {
    Literal(i64),
    Add(Box<IntExpr>, Box<IntExpr>),
    Sub(Box<IntExpr>, Box<IntExpr>),
    Mult(Box<IntExpr>, Box<IntExpr>),
    Roll(DiceNotation), // e.g. 2d6 (a modifier is just `Add(Roll(2d6), Literal(3))`)
    /// Given a creature name and a field name, evaluate the expression stored
    /// in that field (hp, max_hp, base_ac, ac, dex, str, int, wis, con, or a `_mod`
    /// variant such as dex_mod).
    Get(String, String),
}

impl Default for IntExpr {
    fn default() -> Self {
        IntExpr::Literal(0)
    }
}

// refactored under the intuition that dice rolls can be treated as intexprs
// modifers are now just int ops
#[derive(Debug, Clone)]
pub struct DiceNotation {
    pub count: Box<IntExpr>,
    pub sides: Box<IntExpr>,
}

impl DiceNotation {
    /// Convenience for plain-number dice, e.g. `DiceNotation::literal(2, 6)` is 2d6.
    pub fn literal(count: i64, sides: i64) -> Self {
        DiceNotation {
            count: Box::new(IntExpr::Literal(count)),
            sides: Box::new(IntExpr::Literal(sides)),
        }
    }
}

/// Ability modifiers derived from a creature's ability scores.
/// Computed when the creature is loaded; zero by default.
#[derive(Debug, Clone, Default)]
pub struct Modifiers {
    pub dex: IntExpr,
    pub str_: IntExpr,
    pub int: IntExpr,
    pub wis: IntExpr,
    pub con: IntExpr,
}

#[derive(Debug, Clone)]
pub struct Creature {
    pub name: String,
    pub hp: IntExpr,
    pub max_hp: IntExpr,
    /// Base armor class, set by the creature's stat file. Defaults to 10.
    pub base_ac: IntExpr,
    /// Armor class: the DC an attack roll has to clear. Always base AC plus
    /// dex modifier (kept as a live expression, so it follows either one).
    pub ac: IntExpr,
    pub dex: IntExpr,
    pub str_: IntExpr,
    pub int: IntExpr,
    pub wis: IntExpr,
    pub con: IntExpr,
    pub modifiers: Modifiers,
    pub program: Option<Box<Dndp>>,
}

impl Creature {
    /// New creature with the given hp. All ability scores and base AC default to 10
    /// (modifier 0) and there is no program.
    pub fn new(name: &str, hp: i64) -> Self {
        Creature {
            name: name.to_string(),
            hp: IntExpr::Literal(hp),
            max_hp: IntExpr::Literal(hp),
            base_ac: IntExpr::Literal(10),
            ac: IntExpr::Add(
                Box::new(IntExpr::Get(name.to_string(), "base_ac".to_string())),
                Box::new(IntExpr::Get(name.to_string(), "dex_mod".to_string())),
            ),
            dex: IntExpr::Literal(10),
            str_: IntExpr::Literal(10),
            int: IntExpr::Literal(10),
            wis: IntExpr::Literal(10),
            con: IntExpr::Literal(10),
            modifiers: Modifiers::default(),
            program: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Dndp {
    Noop,

    // Creature commands
    CreatureCreate {
        name: String,
        file: String,
    },
    CreatureDestroy {
        name: String,
    },
    CreatureHurt {
        source: String,
        target: String,
        amount: IntExpr,
    },
    CreatureHeal {
        source: String,
        target: String,
        amount: IntExpr,
    },
    CreatureProgram {
        name: String,
        program: Box<Dndp>,
    },
    /// Manually set a creature's field. `value` is evaluated once, right now,
    /// and the resulting number is stored as a literal (dice are rolled once).
    CreatureEdit {
        name: String,
        field: String,
        value: IntExpr,
    },

    // Initiative commands
    /// Add a creature to initiative. With `Some(n)` the roll is `n`;
    /// with `None` it is rolled as d20 + the creature's dex modifier.
    InitAdd {
        name: String,
        roll: Option<u32>,
    },
    InitRemove {
        name: String,
    },
    InitStep,

    // Output
    /// Print the current game state (what the `display` command shows).
    Display,

    // Control flow
    /// Evaluate `roll` (usually dice, e.g. d20 + 3); if the result is >= `dc`,
    /// run `then`, otherwise `otherwise`.
    RollRun {
        roll: IntExpr,
        dc: IntExpr,
        then: Box<Dndp>,
        otherwise: Box<Dndp>,
    },
    Sequence(Box<Dndp>, Box<Dndp>),
}
