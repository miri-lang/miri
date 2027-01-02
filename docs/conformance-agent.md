# Agent conformance corpus

A versioned subset of the conformance suite, published as the contract surface for downstream tooling: pin a Miri toolchain version and assert against this corpus.

Fixtures are executed by `tests/conformance/mod.rs` against the shipped binary. Run them with `make conformance-agent`.

Each fixture carries `// summary:` describing it, plus `// expect: <CODE>` (fail, warn) or `// expect-stdout: <text>` (pass). A live diagnostic code must have a fixture here or an entry in the harness exclusion table with a reason; a code covered by neither fails the completeness gate.


## Error fixtures (`fail/`) — 155

Each program must be rejected with the named code. A fixture whose diagnostic is only raised while the program runs declares `// command: run`.

| Code | Summary |
|---|---|
| MER_IMP_002 | Triggers MER_IMP_002: Imported Name Conflict. |
| MER_LEX_001 | Triggers MER_LEX_001: Invalid Token. |
| MER_LEX_001_macro_bang | Macro invocation with bang operator (Rust-like, not Miri). |
| MER_LEX_002 | Triggers MER_LEX_002: Unclosed Multiline Comment. |
| MER_LEX_003 | Triggers MER_LEX_003: Indentation Mismatch. |
| MER_LEX_005 | Triggers MER_LEX_005: Invalid Binary Literal. |
| MER_LEX_006 | Triggers MER_LEX_006: Invalid Octal Literal. |
| MER_LEX_007 | Triggers MER_LEX_007: Invalid Hex Literal. |
| MER_LEX_008 | Triggers MER_LEX_008: Invalid Number Literal. |
| MER_LEX_011 | Triggers MER_LEX_011: Backslash in Format String. |
| MER_LEX_012 | Triggers MER_LEX_012: Invalid Formatted String Expression. |
| MER_LEX_014 | Triggers MER_LEX_014: Unknown Escape Sequence. |
| MER_MIR_016 | Triggers MER_MIR_016: Polymorphic Recursion. |
| MER_MIR_017 | Triggers MER_MIR_017: Invalid Instantiation Argument. |
| MER_MIR_018 | Triggers MER_MIR_018: Symbol Name Collision. |
| MER_NAM_002 | Triggers MER_NAM_002: Module Not Found. |
| MER_NAM_004 | Triggers MER_NAM_004: a parameter's name starts with an upper-case letter. |
| MER_OWN_003 | Triggers MER_OWN_003: Use of Moved Value. |
| MER_OWN_004 | Triggers MER_OWN_004: Unused Value. |
| MER_OWN_005 | Triggers MER_OWN_005: Drop of a Borrowed Value. |
| MER_OWN_006 | Triggers MER_OWN_006: an equals a container calls on its elements keeps its parameter. |
| MER_OWN_007 | Triggers MER_OWN_007: a drop hook builds a value holding self. |
| MER_OWN_008 | Triggers MER_OWN_008: a list element is handed to a function that keeps it. |
| MER_OWN_008_optional_field | Triggers MER_OWN_008: an optional field is handed to a function that keeps it. |
| MER_OWN_008_out_parameter | Triggers MER_OWN_008: a function keeps the value of its out parameter, which the caller gets back. |
| MER_OWN_009 | Triggers MER_OWN_009: a mapping function returns the element map lends it. |
| MER_OWN_010 | Triggers MER_OWN_010: a list of a resource that does not implement Cloneable is cloned. |
| MER_OWN_011 | Triggers MER_OWN_011: a payload binding is read after a method replaces the value its arm matched. |
| MER_OWN_014 | Triggers MER_OWN_014: a resource is live across a call to a helper that may end the process. |
| MER_PAR_001 | Triggers MER_PAR_001: Unexpected Token. |
| MER_PAR_001_colon_annotation | Colon-style type annotation (Rust-like syntax, not Miri). |
| MER_PAR_001_arrow_return_type | Arrow-style return type (Rust-like syntax, not Miri). |
| MER_PAR_001_brace_block | C-style brace block instead of indentation-based. |
| MER_PAR_001_elif | elif keyword (Python-like, not Miri). |
| MER_PAR_001_impl_block | impl block (Rust-like, not Miri). |
| MER_PAR_002 | Triggers MER_PAR_002: Unexpected End of File. |
| MER_PAR_003 | Triggers MER_PAR_003: Invalid Type Declaration. |
| MER_PAR_004 | Triggers MER_PAR_004: Invalid Left-Hand Side Expression. |
| MER_PAR_005 | Triggers MER_PAR_005: Invalid Integer Literal. |
| MER_PAR_010 | Triggers MER_PAR_010: Duplicate Match Pattern. |
| MER_PAR_010_rewritten_arm | Triggers MER_PAR_010: a literal arm over an optional repeats the arm that spells 'Some' of it. |
| MER_PAR_011 | Triggers MER_PAR_011: Missing Match Branches. |
| MER_PAR_012 | Triggers MER_PAR_012: Missing Struct Member Type. |
| MER_PAR_013 | Triggers MER_PAR_013: Missing Struct Members. |
| MER_PAR_014 | Triggers MER_PAR_014: Missing Enum Members. |
| MER_PAR_015 | Triggers MER_PAR_015: Missing Type Expression. |
| MER_PAR_016 | Triggers MER_PAR_016: Missing Constant Initializer. |
| MER_PAR_017 | Triggers MER_PAR_017: Invalid Modifier Combination. |
| MER_PAR_018 | Triggers MER_PAR_018: Unknown Runtime. |
| MER_PAR_019 | Triggers MER_PAR_019: Unsupported Attribute Target. |
| MER_PAR_020 | Triggers MER_PAR_020: Unsupported C-Style Operator. |
| MER_PAR_021 | Triggers MER_PAR_021: Recursion Limit Exceeded. |
| MER_PAR_024 | Triggers MER_PAR_024: a function names one parameter twice. |
| MER_RT_001 | Triggers MER_RT_001: an integer division whose divisor is zero at run time. |
| MER_RT_002 | Triggers MER_RT_002: an integer remainder whose divisor is zero at run time. |
| MER_RT_003 | Triggers MER_RT_003: an integer sum that does not fit its type at run time. |
| MER_RT_004 | Triggers MER_RT_004: an argument computed at run time that fails its parameter's guard. |
| MER_RT_005 | Triggers MER_RT_005: an assertion failed at run time. |
| MER_RT_006 | Triggers MER_RT_006: a read through an address nothing maps causes a segmentation fault. |
| MER_RT_011 | Triggers MER_RT_011: an index past the end of a fixed-size array at run time. |
| MER_RT_012 | Triggers MER_RT_012: the program calls panic and stops where it stands. |
| MER_RT_015 | Triggers MER_RT_015: a test helper releases one heap block twice. |
| MER_RT_016 | Triggers MER_RT_016: a comparator grows the list the runtime is sorting with it. |
| MER_RT_017 | Triggers MER_RT_017: a test helper hands a writing method's check a receiver two references hold. |
| MER_RT_019 | Triggers MER_RT_019: a range of strings starts at a computed bound of two characters. |
| MER_RT_020 | Triggers MER_RT_020: a function that always calls itself outgrows the stack. |
| MER_RT_021 | Triggers MER_RT_021: a test helper gives a value whose release runs a drop hook a second holder. |
| MER_RT_023 | Triggers MER_RT_023: a forall range starts at a bound computed below zero. |
| MER_TAR_002 | Triggers MER_TAR_002: Unsupported Operation in GPU Code. |
| MER_TAR_005 | Triggers MER_TAR_005: Invalid GPU Parallel Construct. |
| MER_TAR_006 | Triggers MER_TAR_006: GPU Residency Violation. |
| MER_TAR_007 | Triggers MER_TAR_007: Type Not Accelerable. |
| MER_TAR_008 | Triggers MER_TAR_008: GPU-Incompatible Function Signature. |
| MER_TAR_009 | Triggers MER_TAR_009: Value Out of Range for GPU Storage. |
| MER_TYP_002 | Triggers MER_TYP_002: Type Mismatch. |
| MER_TYP_002_match_value_mismatch | match expression with genuinely mismatched value arm types |
| MER_TYP_011 | Triggers MER_TYP_011: Non-Exhaustive Enum Match. |
| MER_TYP_012 | Triggers MER_TYP_012: Unknown Attribute. |
| MER_TYP_013 | Triggers MER_TYP_013: Attribute Not Valid. |
| MER_TYP_013_must_use_without_result | Triggers MER_TYP_013: @must_use on a function that declares no return type, so there is no result to read. |
| MER_TYP_014 | Triggers MER_TYP_014: Attribute Argument Missing. |
| MER_TYP_015 | Triggers MER_TYP_015: Attribute Argument Extra. |
| MER_TYP_016 | Triggers MER_TYP_016: Invalid Regex Literal. |
| MER_TYP_017 | Triggers MER_TYP_017: Invalid Test Function Signature. |
| MER_TYP_018 | Triggers MER_TYP_018: Missing Required Attribute. |
| MER_TYP_030 | Triggers MER_TYP_030: Argument Count Mismatch. |
| MER_TYP_031 | Triggers MER_TYP_031: Argument Order Error. |
| MER_TYP_032 | Triggers MER_TYP_032: Not Callable. |
| MER_TYP_033 | Triggers MER_TYP_033: Field Not Found. |
| MER_TYP_034 | Triggers MER_TYP_034: Undefined Name. |
| MER_TYP_034_null_literal | null literal (JavaScript/C-like, not Miri). |
| MER_TYP_038 | Triggers MER_TYP_038: a match over an enum that leaves a variant uncovered. |
| MER_TYP_039 | Triggers MER_TYP_039: Invalid Collection Element Type. |
| MER_TYP_040 | Triggers MER_TYP_040: Invalid Index Operation. |
| MER_TYP_041 | Triggers MER_TYP_041: Invalid Slice Operation. |
| MER_TYP_042 | Triggers MER_TYP_042: Immutability Violation. |
| MER_TYP_042_lent_parameter | Triggers MER_TYP_042: a method that writes its receiver is called on a parameter the function was lent. |
| MER_TYP_042_type_parameter | Triggers MER_TYP_042: a generic function calls a method on a parameter it was lent, at a type whose method writes its receiver. |
| MER_TYP_043 | Triggers MER_TYP_043: Type Not Found. |
| MER_PAR_001_let_mut | let mut binding (Rust-like, not Miri). |
| MER_PAR_001_out_before_name | The word out written before the name of a named argument instead of after it. |
| MER_TYP_044 | Triggers MER_TYP_044: Type Already Defined. |
| MER_TYP_048 | Triggers MER_TYP_048: Type Inference Failure. |
| MER_TYP_049 | A shared variable is declared outside a GPU function. |
| MER_TYP_050 | A continue statement appears outside any enclosing loop. |
| MER_TYP_051 | Triggers MER_TYP_051: Range Type Mismatch. |
| MER_TYP_053 | Triggers MER_TYP_053: Invalid Vector Builtin. |
| MER_TYP_054 | Triggers MER_TYP_054: Invalid Function Signature. |
| MER_TYP_054_out_default | An out parameter is declared with a default value, which is no place a call can write. |
| MER_TYP_060 | Triggers MER_TYP_060: Invalid Async or Await Usage. |
| MER_TYP_062_destructuring_size | A destructuring binding names fewer parts than the tuple has elements. |
| MER_TYP_063 | Triggers MER_TYP_063: Invalid Cast. |
| MER_TYP_064 | Triggers MER_TYP_064: a loop variable takes the name of a constant. |
| MER_TYP_065 | Triggers MER_TYP_065: Invalid Constant Arithmetic. |
| MER_TYP_067 | Triggers MER_TYP_067: Type Not Valid in String Interpolation. |
| MER_TYP_068 | Triggers MER_TYP_068: Integer Literal Out of Range. |
| MER_TYP_069 | Triggers MER_TYP_069: a top-level statement beside a declared 'main'. |
| MER_TYP_070 | Triggers MER_TYP_070: two top-level functions share a name. |
| MER_TYP_075 | Triggers MER_TYP_075: a struct with no ordering is compared with `<`. |
| MER_TYP_076 | Triggers MER_TYP_076: a value argument is computed from a binding known only while the program runs. |
| MER_TYP_077 | Triggers MER_TYP_077: a value argument is zero. |
| MER_TYP_078 | Triggers MER_TYP_078: a method is read as a value without a call. |
| MER_TYP_079 | Triggers MER_TYP_079: a class with its own equals and no hash is a Set element. |
| MER_TYP_080 | Triggers MER_TYP_080: a type set is written as the type of a binding. |
| MER_TYP_081 | Triggers MER_TYP_081: a closure capturing self is stored in a field of self. |
| MER_TYP_082 | Triggers MER_TYP_082: a format spec gives a precision without its type. |
| MER_TYP_083 | Triggers MER_TYP_083: a for loop walks a tuple whose elements differ in type. |
| MER_TYP_084 | Triggers MER_TYP_084: 'main' declares a parameter. |
| MER_TYP_085 | Triggers MER_TYP_085: an enum is declared inside a function body. |
| MER_TYP_086 | Triggers MER_TYP_086: a for loop steps through a range of floats. |
| MER_TYP_087 | Triggers MER_TYP_087: a generic trait method is called through a value of the trait type. |
| MER_TYP_088 | Triggers MER_TYP_088: a subclass redeclares a generic method of the class it extends. |
| MER_TYP_089 | Triggers MER_TYP_089: a method taking Self is called through a value of the trait type. |
| MER_TYP_089_equality_on_trait_values | Triggers MER_TYP_089: `==` compares two values of the trait Equatable, whose equals takes Self. |
| MER_TYP_089_nested_self_return | Triggers MER_TYP_089: a method returning Self inside another type is called through a value of the trait type. |
| MER_TYP_090 | Triggers MER_TYP_090: a closure writes to a binding it captured. |
| MER_TYP_091 | Triggers MER_TYP_091: a class method assigns its whole receiver. |
| MER_TYP_092 | Triggers MER_TYP_092: a program marks its own enum `@optional`, which the standard library's Option already is. |
| MER_TYP_093 | Triggers MER_TYP_093: a program marks its own trait `@copy_trait`, which the standard library's Cloneable already is. |
| MER_TYP_094 | Triggers MER_TYP_094: a constant argument its parameter's guard refuses. |
| MER_TYP_095 | Triggers MER_TYP_095: a function reads a script's top-level `let`. |
| MER_TYP_096 | Triggers MER_TYP_096: a `const` is bound to a list built by a call. |
| MER_TYP_097 | Triggers MER_TYP_097: an `init` ends with a field that has no value. |
| MER_TYP_098 | Triggers MER_TYP_098: a class declares a field its parent declares. |
| MER_TYP_099 | Triggers MER_TYP_099: a method writes the binding of a loop over a call's result. |
| MER_TYP_100 | Triggers MER_TYP_100: a loop writing its elements pushes onto the list it walks. |
| MER_TYP_101 | Triggers MER_TYP_101: two instances of a class with no equals are compared with ==. |
| MER_TYP_102 | Triggers MER_TYP_102: a subclass names a trait its base class already implements. |
| MER_TYP_103 | Triggers MER_TYP_103: the value of a compound assignment is bound by let. |
| MER_TYP_105 | Triggers MER_TYP_105: a literal past the largest f32 is stored in an f32. |
| MER_TYP_106 | Triggers MER_TYP_106: a subclass declares its own compare below the class implementing Comparable. |
| MER_TYP_108 | Triggers MER_TYP_108: a call does not spell out before the argument its callee writes. |
| MER_TYP_108_named | A named argument does not spell out after its name, before the place its callee writes. |
| MER_TYP_109 | Triggers MER_TYP_109: a call spells out before an argument its callee only reads. |
| MER_TYP_109_named | A named argument spells out for a parameter its callee only reads. |

## Warning fixtures (`warn/`) — 17

Each program must emit the named code at warning severity and still compile (`ok: true`).

| Code | Summary |
|---|---|
| MER_IMP_004 | Triggers MER_IMP_004: Duplicate Import. |
| MER_IMP_005 | Triggers MER_IMP_005: Unused Import. |
| MER_NAM_001 | Triggers MER_NAM_001: Deprecated Kernel Context Identifier. |
| MER_OWN_001 | Triggers MER_OWN_001: Resource Not Consumed at Scope Exit. |
| MER_TAR_011 | Triggers MER_TAR_011: Idle Kernel Threads. |
| MER_TAR_012 | Triggers MER_TAR_012: Unswapped Frame Buffers. |
| MER_TYP_023 | Triggers MER_TYP_023: Unnecessary Double Negation. |
| MER_TYP_024 | Triggers MER_TYP_024: Decrement Operator Not Supported. |
| MER_TYP_025 | Triggers MER_TYP_025: Unnecessary Optional Declaration. |
| MER_TYP_026 | Triggers MER_TYP_026: Deprecated Attribute Spelling. |
| MER_TYP_027 | Triggers MER_TYP_027: @deprecated Attribute. |
| MER_TYP_071 | Triggers MER_TYP_071: Unused Local. |
| MER_TYP_072 | Triggers MER_TYP_072: Unused Parameter. |
| MER_TYP_073 | Triggers MER_TYP_073: Unused Private Declaration. |
| MER_TYP_074 | Triggers MER_TYP_074: Unreachable Statement. |
| MER_TYP_104 | Triggers MER_TYP_104: the result of a function marked @must_use is ignored. |
| MER_TYP_107 | Triggers MER_TYP_107: an arm follows one whose binding matches every value. |

## Accepted fixtures (`pass/`) — 164

Near-miss twins of the rejected programs, plus representative end-to-end programs. Each must compile, run, and exit zero.

| Fixture | Summary |
|---|---|
| MER_IMP_002 | Accepted counterpart of MER_IMP_002: Imported Name Conflict does not fire. |
| MER_IMP_004 | Accepted counterpart of MER_IMP_004: Duplicate Import does not fire. |
| MER_IMP_005 | Accepted counterpart of MER_IMP_005: Unused Import does not fire. |
| MER_LEX_002 | Accepted counterpart of MER_LEX_002: Unclosed Multiline Comment does not fire. |
| MER_LEX_003 | Accepted counterpart of MER_LEX_003: Indentation Mismatch does not fire. |
| MER_LEX_005 | Accepted counterpart of MER_LEX_005: Invalid Binary Literal does not fire. |
| MER_LEX_006 | Accepted counterpart of MER_LEX_006: Invalid Octal Literal does not fire. |
| MER_LEX_007 | Accepted counterpart of MER_LEX_007: Invalid Hex Literal does not fire. |
| MER_LEX_008 | Accepted counterpart of MER_LEX_008: Invalid Number Literal does not fire. |
| MER_LEX_010 | Accepted counterpart of MER_LEX_010: Invalid Formatted String does not fire. |
| MER_LEX_011 | Accepted counterpart of MER_LEX_011: Backslash in Format String does not fire. |
| MER_LEX_012 | Accepted counterpart of MER_LEX_012: Invalid Formatted String Expression does not fire. |
| MER_LEX_014 | Accepted counterpart of MER_LEX_014: Unknown Escape Sequence does not fire. |
| MER_MIR_001 | Accepted counterpart of MER_MIR_001: Unsupported Expression does not fire. |
| MER_MIR_002 | Accepted counterpart of MER_MIR_002: Unsupported Statement does not fire. |
| MER_MIR_005 | Accepted counterpart of MER_MIR_005: Break Outside Loop does not fire. |
| MER_MIR_007 | Accepted counterpart of MER_MIR_007: Unsupported Left-Hand Side does not fire. |
| MER_MIR_008 | Accepted counterpart of MER_MIR_008: Unsupported Operator does not fire. |
| MER_MIR_010 | Accepted counterpart of MER_MIR_010: Invalid GPU Launch Arguments does not fire. |
| MER_MIR_012 | Accepted counterpart of MER_MIR_012: Missing Struct Field does not fire. |
| MER_MIR_016 | Accepted counterpart of MER_MIR_016: a class that calls itself through a trait at its own type argument is compiled once. |
| MER_MIR_017 | Accepted counterpart of MER_MIR_017: a value argument computed from the class's own folds to the instantiation it names. |
| MER_MIR_018 | Accepted counterpart of MER_MIR_018: the function is named apart from the kernel that calls it. |
| MER_NAM_001 | Accepted counterpart of MER_NAM_001: Deprecated Kernel Context Identifier does not fire. |
| MER_NAM_002 | Accepted counterpart of MER_NAM_002: Module Not Found does not fire. |
| MER_NAM_003 | Accepted counterpart of MER_NAM_003: Invalid Import Path does not fire. |
| MER_NAM_004 | Accepted counterpart of MER_NAM_004: value bindings start lower case, after any leading underscores. |
| MER_OWN_004 | Accepted counterpart of MER_OWN_004: Unused Value does not fire. |
| MER_OWN_005 | Accepted counterpart of MER_OWN_005: dropping a local the scope owns runs its hook once. |
| MER_OWN_006 | Accepted counterpart of MER_OWN_006: equals only reads its parameter, and a method called by name keeps it. |
| MER_OWN_007 | Accepted counterpart of MER_OWN_007: a drop hook copies the plain data out of self and lends self to a reader. |
| MER_OWN_008 | Accepted counterpart of MER_OWN_008: the element is removed from the list and handed over owned. |
| MER_OWN_008_optional_field | Accepted counterpart of MER_OWN_008: take() empties the optional field and hands its value to the keeper. |
| MER_OWN_008_out_parameter | Accepted counterpart of MER_OWN_008: replace gives the caller a new value and hands the old one to the keeper. |
| MER_OWN_009 | Accepted counterpart of MER_OWN_009: the mapping function builds a new value from the element it is lent. |
| MER_OWN_010 | Accepted counterpart of MER_OWN_010: the resource implements Cloneable, so each element is copied by its own clone. |
| MER_OWN_011 | Accepted counterpart of MER_OWN_011: the payload binding is read before the method replaces the matched value. |
| MER_OWN_014 | Accepted counterpart of MER_OWN_014: the resource is released with drop() before the call that may end the process, so its hook runs. |
| MER_PAR_001 | Correct type annotation syntax without colon |
| MER_PAR_002 | Accepted counterpart of MER_PAR_002: Unexpected End of File does not fire. |
| MER_PAR_003 | Accepted counterpart of MER_PAR_003: Invalid Type Declaration does not fire. |
| MER_PAR_005 | Accepted counterpart of MER_PAR_005: Invalid Integer Literal does not fire. |
| MER_PAR_006 | Accepted counterpart of MER_PAR_006: Invalid Float Literal does not fire. |
| MER_PAR_007 | Accepted counterpart of MER_PAR_007: Invalid String Literal does not fire. |
| MER_PAR_008 | Accepted counterpart of MER_PAR_008: Invalid Boolean Literal does not fire. |
| MER_PAR_010 | Accepted counterpart of MER_PAR_010: Duplicate Match Pattern does not fire. |
| MER_PAR_010_rewritten_arm | Accepted counterpart of MER_PAR_010: the arms over the optional match different values. |
| MER_PAR_011 | Accepted counterpart of MER_PAR_011: Missing Match Branches does not fire. |
| MER_PAR_012 | Accepted counterpart of MER_PAR_012: Missing Struct Member Type does not fire. |
| MER_PAR_013 | Accepted counterpart of MER_PAR_013: Missing Struct Members does not fire. |
| MER_PAR_014 | Accepted counterpart of MER_PAR_014: Missing Enum Members does not fire. |
| MER_PAR_015 | Accepted counterpart of MER_PAR_015: Missing Type Expression does not fire. |
| MER_PAR_016 | Accepted counterpart of MER_PAR_016: Missing Constant Initializer does not fire. |
| MER_PAR_017 | Accepted counterpart of MER_PAR_017: Invalid Modifier Combination does not fire. |
| MER_PAR_020 | Accepted counterpart of MER_PAR_020: Unsupported C-Style Operator does not fire. |
| MER_PAR_021 | Accepted counterpart of MER_PAR_021: Recursion Limit Exceeded does not fire. |
| MER_PAR_024 | Accepted counterpart of MER_PAR_024: each parameter has its own name. |
| MER_RT_001 | Accepted counterpart of MER_RT_001: a non-zero divisor divides normally. |
| MER_RT_002 | Accepted counterpart of MER_RT_002: a non-zero divisor yields a remainder. |
| MER_RT_003 | Accepted counterpart of MER_RT_003: a sum that fits its type adds normally. |
| MER_RT_004 | Accepted counterpart of MER_RT_004: an argument that satisfies its parameter's guard. |
| MER_RT_005 | Accepted counterpart of MER_RT_005: an assertion passes at run time. |
| MER_RT_006 | Accepted counterpart of MER_RT_006: a program that reads only what it owns ends normally. |
| MER_RT_011 | Accepted counterpart of MER_RT_011: an index inside the array reads its element. |
| MER_RT_012 | Accepted counterpart of MER_RT_012: the guarded case never reaches the panic. |
| MER_RT_015 | Accepted counterpart of MER_RT_015: every value is released once, by reference counting. |
| MER_RT_016 | Accepted counterpart of MER_RT_016: sorted_by sorts a copy, so a comparator may grow the receiver. |
| MER_RT_017 | Accepted counterpart of MER_RT_017: a writer called on a shared list copies it first, so its receiver arrives unique. |
| MER_RT_019 | Accepted counterpart of MER_RT_019: a computed bound of one character steps by code point. |
| MER_RT_020 | Accepted counterpart of MER_RT_020: the recursion stops at a base case inside the stack. |
| MER_RT_021 | Accepted counterpart of MER_RT_021: a resource moved from binding to binding keeps one holder, and its hook runs once. |
| MER_RT_023 | Accepted counterpart of MER_RT_023: a forall range computed at run time starts at zero and runs upward. |
| MER_TAR_002 | Accepted counterpart of MER_TAR_002: Unsupported Operation in GPU Code does not fire. |
| MER_TAR_005 | Accepted counterpart of MER_TAR_005: Invalid GPU Parallel Construct does not fire. |
| MER_TAR_011 | Accepted counterpart of MER_TAR_011: Idle Kernel Threads does not fire. |
| MER_TAR_012 | Accepted counterpart of MER_TAR_012: a frame that swaps its two buffers advances. |
| MER_TYP_002 | Correct type in variable initialization - string assigned to string |
| assignment_match_arms | match arm bodies that are assignments produce no value type |
| destructuring_bindings | A parenthesised binding destructures a tuple, in a let and beside a for loop's index |
| MER_TYP_011 | Accepted counterpart of MER_TYP_011: Non-Exhaustive Enum Match does not fire. |
| MER_TYP_012 | Accepted counterpart of MER_TYP_012: Unknown Attribute does not fire. |
| MER_TYP_013 | Accepted counterpart of MER_TYP_013: Attribute Not Valid does not fire. |
| MER_TYP_014 | Accepted counterpart of MER_TYP_014: Attribute Argument Missing does not fire. |
| MER_TYP_015 | Accepted counterpart of MER_TYP_015: Attribute Argument Extra does not fire. |
| MER_TYP_017 | Accepted counterpart of MER_TYP_017: Invalid Test Function Signature does not fire. |
| MER_TYP_018 | Accepted counterpart of MER_TYP_018: Missing Required Attribute does not fire. |
| MER_TYP_019 | Accepted counterpart of MER_TYP_019: GPU Launch Block Dimensions Invalid does not fire. |
| MER_TYP_021 | Accepted counterpart of MER_TYP_021: GPU Function Host Buffer Mismatch does not fire. |
| MER_TYP_022 | Accepted counterpart of MER_TYP_022: GPU Launch Block Size Not Literal does not fire. |
| MER_TYP_023 | Accepted counterpart of MER_TYP_023: Unnecessary Double Negation does not fire. |
| MER_TYP_024 | Accepted counterpart of MER_TYP_024: Decrement Operator Not Supported does not fire. |
| MER_TYP_025 | Accepted counterpart of MER_TYP_025: Unnecessary Optional Declaration does not fire. |
| MER_TYP_026 | Accepted counterpart of MER_TYP_026: Deprecated Attribute Spelling does not fire. |
| MER_TYP_027 | Accepted counterpart of MER_TYP_027: @deprecated Attribute does not fire. |
| MER_TYP_030 | Function called with required argument |
| MER_TYP_031 | Accepted counterpart of MER_TYP_031: Argument Order Error does not fire. |
| MER_TYP_032 | Callable function can be invoked |
| MER_TYP_033 | Accepted counterpart of MER_TYP_033: Field Not Found does not fire. |
| MER_TYP_034 | Defined variable can be referenced |
| MER_TYP_035 | Accepted counterpart of MER_TYP_035: Name Not Visible does not fire. |
| MER_TYP_038 | Covering every variant clears MER_TYP_038. |
| MER_TYP_039 | Accepted counterpart of MER_TYP_039: Invalid Collection Element Type does not fire. |
| MER_TYP_040 | Accepted counterpart of MER_TYP_040: Invalid Index Operation does not fire. |
| MER_TYP_042 | Mutable variable can be reassigned |
| MER_TYP_042_lent_parameter | Accepted counterpart of MER_TYP_042: the parameter is declared out, so the push lands in the caller's list. |
| MER_TYP_042_type_parameter | Accepted counterpart of MER_TYP_042: the parameter of the generic function is declared out, so each call says it writes the caller's value. |
| MER_TYP_043 | Accepted counterpart of MER_TYP_043: Type Not Found does not fire. |
| MER_TYP_044 | Accepted counterpart of MER_TYP_044: Type Already Defined does not fire. |
| MER_TYP_048 | Accepted counterpart of MER_TYP_048: Type Inference Failure does not fire. |
| MER_TYP_049 | An ordinary local declaration outside a GPU function is accepted. |
| MER_TYP_050 | A continue statement inside a loop skips the current iteration. |
| MER_TYP_051 | Accepted counterpart of MER_TYP_051: Range Type Mismatch does not fire. |
| MER_TYP_054 | Accepted counterpart of MER_TYP_054: Invalid Function Signature does not fire. |
| MER_TYP_064 | Accepted counterpart of MER_TYP_064: Shadowing Not Allowed does not fire. |
| MER_TYP_065 | Accepted counterpart of MER_TYP_065: Invalid Constant Arithmetic does not fire. |
| MER_TYP_067 | Accepted counterpart of MER_TYP_067: Type Not Valid in String Interpolation does not fire. |
| MER_TYP_068 | Small integer literal fits in range |
| MER_TYP_069 | Accepted counterpart of MER_TYP_069: the statement moved into 'main'. |
| MER_TYP_070 | Accepted counterpart of MER_TYP_070: the second function is renamed. |
| MER_TYP_071 | Accepted counterpart of MER_TYP_071: Unused Local does not fire. |
| MER_TYP_072 | Accepted counterpart of MER_TYP_072: Unused Parameter does not fire. |
| MER_TYP_073 | Accepted counterpart of MER_TYP_073: Unused Private Declaration does not fire. |
| MER_TYP_074 | Accepted counterpart of MER_TYP_074: Unreachable Statement does not fire. |
| MER_TYP_075 | Accepted counterpart of MER_TYP_075: the ordered member is compared. |
| MER_TYP_076 | Accepted counterpart of MER_TYP_076: the value argument is computed from a `const`. |
| MER_TYP_077 | Accepted counterpart of MER_TYP_077: the value argument is one. |
| MER_TYP_078 | Accepted counterpart of MER_TYP_078: the call is wrapped in a lambda. |
| MER_TYP_079 | Accepted counterpart of MER_TYP_079: the class implements Hashable beside equals. |
| MER_TYP_080 | Accepted counterpart of MER_TYP_080: the set bounds a type parameter, and the binding takes one member. |
| MER_TYP_081 | Accepted counterpart of MER_TYP_081: the closure takes the object as a parameter instead of capturing it. |
| MER_TYP_082 | Accepted counterpart of MER_TYP_082: the precision carries type f. |
| MER_TYP_083 | Accepted counterpart of MER_TYP_083: the loop walks a tuple whose elements share one type. |
| MER_TYP_084 | Accepted counterpart of MER_TYP_084: 'main' reads its arguments through Args. |
| MER_TYP_085 | Accepted counterpart of MER_TYP_085: the enum is declared at the top level of the file. |
| MER_TYP_086 | Accepted counterpart of MER_TYP_086: the loop steps through integers and scales them. |
| MER_TYP_087 | Accepted counterpart of MER_TYP_087: the value is taken at a type parameter bounded by the trait. |
| MER_TYP_088 | Accepted counterpart of MER_TYP_088: the part that varies is a non-generic method the subclass overrides. |
| MER_TYP_089 | Accepted counterpart of MER_TYP_089: both values are taken at one type parameter bounded by the trait. |
| MER_TYP_090 | Accepted counterpart of MER_TYP_090: the state lives in a class instance the closure captures. |
| MER_TYP_091 | Accepted counterpart of MER_TYP_091: the class method assigns the fields, and an enum method replaces its receiver. |
| MER_TYP_092 | Accepted counterpart of MER_TYP_092: the enum of the optional's shape is declared without the marker, beside `T?`. |
| MER_TYP_093 | Accepted counterpart of MER_TYP_093: the trait of the copy trait's shape is declared without the marker. |
| MER_TYP_094 | Accepted counterpart of MER_TYP_094: the constant argument is one the guard admits. |
| MER_TYP_095 | Accepted counterpart of MER_TYP_095: the value every function reads is a `const`. |
| MER_TYP_096 | Accepted counterpart of MER_TYP_096: the `const` holds an array literal of constants. |
| MER_TYP_097 | Accepted counterpart of MER_TYP_097: `init` sets every field, and an optional one may be left out. |
| MER_TYP_098 | Accepted counterpart of MER_TYP_098: the class sets the inherited field and names its own another way. |
| MER_TYP_099 | Accepted counterpart of MER_TYP_099: the result is bound to a `var` and the loop walks that. |
| MER_TYP_100 | Accepted counterpart of MER_TYP_100: the new rows are collected and pushed after the loop. |
| MER_TYP_103 | Accepted counterpart of MER_TYP_103: the assignment stands on its own line and the target is read after it. |
| MER_TYP_104 | Accepted counterpart of MER_TYP_104: the result of the function marked @must_use is tested. |
| MER_TYP_105 | Accepted counterpart of MER_TYP_105: a float holds the number, and an explicit narrowing gives infinity. |
| MER_TYP_106 | Accepted counterpart of MER_TYP_106: the base writes the order once over a key the subclass overrides. |
| MER_TYP_107 | Accepted counterpart of MER_TYP_107: an arm naming a constant compares, so the arms after it run. |
| MER_TYP_108 | Accepted counterpart of MER_TYP_108: the call spells out before the argument its callee writes. |
| MER_TYP_108_named | Accepted counterpart of MER_TYP_108_named: named arguments spell out after the name, in any order. |
| MER_TYP_109 | Accepted counterpart of MER_TYP_109: an argument its callee only reads carries no mark. |
| e2e_enum | End-to-end enum match expression |
| e2e_generic_identity | End-to-end identity function without generic |
| e2e_hello | End-to-end hello world program |
| e2e_projected_field_collection_mutators | A struct field passed to an intercepted collection mutator is typed as the field, not as the struct it was read from |
| e2e_struct | End-to-end struct construction and field access |
| e2e_tail_if_result | A tail if/else is the function's implicit return value, for a must_use type and an optional alike |
| generated_class_equality | A class implementing Equatable and Hashable without writing equals or hash compares and hashes every field |
