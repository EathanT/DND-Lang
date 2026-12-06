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

The interpreter also supports a surface syntax for executing commands directly from source code:

- creature create NAME FILE
- creature destroy NAME
- creature hurt SOURCE TARGET AMOUNT
- creature heal SOURCE TARGET AMOUNT
- init add NAME
- init add NAME ROLL
- init remove NAME
- init step

# Source Interpretation

The interpreter can now accept DND Lang source code directly. It processes the source line by line, splits commands using whitespace, validates the command structure, and executes the corresponding instructions using the existing Dndp interpreter.

Comments beginning with # and blank lines are ignored. Invalid commands produce errors containing the corresponding source line number.

# Next steps

The next steps are to continue expanding the interpreter's source syntax, including dice expressions, and test the semantics to ensure that they work as intended.

We also need to add a layer of syntactic sugar on top of dndp (see BF HW1 for an example).

TODO: define the syntactic sugar DNDPS on top of DNDP, and the interpreter for that sugar DNDIS.

# DNDP interpreter pipeline
"creature create Karlach tiefling\ninit add Karlach"

The source interpreter breaks the program apart by newline to make commands, then by whitespace to interpret the individual commands. It performs additional verification to ensure that commands are valid before executing them.

The interpreter handles source interpretation directly, as RandProg does, without requiring a separate lexer or parser.

# Haha funny collatz conjecture
Since all the creatures can just be viewed as variables, and roll_run lets you set up infinite branches, you can just give your hero agency and have it iterate through a program that simulates the collatz conjecture.
