#[derive(Debug, Clone)]
pub enum IntExpr {
    Literal(i64),
    Add(Box<IntExpr>, Box<IntExpr>),
    Sub(Box<IntExpr>, Box<IntExpr>),
    Mult(Box<IntExpr>, Box<IntExpr>),
    Roll(DiceNotation), // e.g. 2d6+3
}

#[derive(Debug, Clone)]
pub struct DiceNotation {
    pub count: Box<IntExpr>,
    pub sides: Box<IntExpr>,
    pub modifier: Box<IntExpr>,
}

impl DiceNotation {
    /// Convenience for plain-number dice, e.g. `DiceNotation::literal(1, 20, 3)` is 1d20+3.
    pub fn literal(count: i64, sides: i64, modifier: i64) -> Self {
        DiceNotation {
            count: Box::new(IntExpr::Literal(count)),
            sides: Box::new(IntExpr::Literal(sides)),
            modifier: Box::new(IntExpr::Literal(modifier)),
        }
    }
}

/// Ability modifiers derived from a creature's ability scores.
/// Computed when the creature is loaded; zero by default.
#[derive(Debug, Clone, Default)]
pub struct Modifiers {
    pub dex: i64,
    pub str_: i64,
    pub int: i64,
    pub wis: i64,
    pub con: i64,
}

#[derive(Debug, Clone)]
pub struct Creature {
    pub name: String,
    pub hp: i64,
    pub max_hp: i64,
    pub dex: i64,
    pub str_: i64,
    pub int: i64,
    pub wis: i64,
    pub con: i64,
    pub modifiers: Modifiers,
    pub program: Option<Box<Dndp>>,
}

impl Creature {
    /// New creature with the given hp. All ability scores default to 10
    /// (modifier 0) and there is no program.
    pub fn new(name: &str, hp: i64) -> Self {
        Creature {
            name: name.to_string(),
            hp,
            max_hp: hp,
            dex: 10,
            str_: 10,
            int: 10,
            wis: 10,
            con: 10,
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

    // Control flow
    /// Roll `dice`; if result >= `dc`, run `then`, otherwise `otherwise`.
    RollRun {
        dice: DiceNotation,
        dc: IntExpr,
        then: Box<Dndp>,
        otherwise: Box<Dndp>,
    },
    Sequence(Box<Dndp>, Box<Dndp>),
}
