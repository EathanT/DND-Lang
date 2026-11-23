# DND-Lang
A toy programming language named DND Lang. The language will represent a D&amp;D session as a collection of entities, relationships, and actions that modify the current game state

# Currently drafted

## Program state
The program state is currently formalized as the state of the creature_tracker (hashmap analogous to RandProg variable map), init_tracker (vector of creatures and their initiatives), and rng_source (source of random number generation, analogous to "platform specific" code in HW2). INPUT and OUTPUT are the state of these three variables within the interpreter, similar to the state of the WHILE, FORLOOP, and HALT program in HW2.

## Syntax
- creature_create(string, string)
- creature_destroy(string)
- creature_program(string, dndp)
- init_add(string)
- init_remove(string)
- init_step()
- roll_run(IntExpr, IntExpr, dndp)

# Next steps
The next steps are to test the semantics via the interpreter, and ensure that they actually work as intended.

We also need to add a layer of syntactic sugar on top of dndp (see BF HW1 for an example).

TODO: define the syntactic sugar DNDPS on top of DNDP, and the interpreter for that sugar DNDIS.

# DNDP interpreter pipeline
"creature create Karlach tiefling\ninit add Karlach"

The lexer breaks the program apart by \n to make commands, then by whitespace to make sense of those commands (on top of additional verification to ensure that all words are legal)

The "interpreter" will also handle lexing, as RandProg does.
