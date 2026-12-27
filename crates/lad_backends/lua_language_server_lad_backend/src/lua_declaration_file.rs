use serde::Serialize;

/// Basic primitive types supported by Lua Language Server annotations.
///
/// These correspond to the fundamental Lua types that can be used in type annotations.
///
/// # Example
/// ```lua
/// ---@type nil
/// local my_nil = nil
///
/// ---@type boolean
/// local my_bool = true
///
/// ---@type string
/// local my_string = "hello"
///
/// ---@type number
/// local my_number = 42.5
///
/// ---@type integer
/// local my_int = 42
///
/// ---@type function
/// local my_func = function() end
///
/// ---@type table
/// local my_table = {}
/// ```
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LuaPrimitiveType {
    Nil,
    Boolean,
    String,
    Number,
    Integer,
    Function,
    Table,
}

/// Represents a Lua type (can be primitive, alias, union, array, function, etc.)
///
/// Supports all Lua Language Server type annotations including complex types
/// like unions, arrays, generics, and table literals.
///
/// # Examples
/// ```lua
/// ---@type string                    -- Primitive type
/// ---@type MyClass                   -- Alias type
/// ---@type string | number           -- Union type
/// ---@type string[]                  -- Array type
/// ---@type [string, number]          -- Tuple type
/// ---@type table<string, number>     -- Dictionary type
/// ---@type { name: string, age: number } -- Table literal
/// ---@type fun(x: number): string    -- Function type
/// ---@type MyClass<T>                -- Generic type
/// ---@type "left" | "right"          -- Literal types
/// ```
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", content = "value")]
pub enum LuaType {
    Primitive(LuaPrimitiveType), // "number", "string", "boolean", etc.
    Alias(String),
    Union(Vec<LuaType>),
    Array(Box<LuaType>),
    Tuple(Vec<LuaType>),
    Variadic(Box<LuaType>), // should be converted to varargs
    Dictionary {
        key: Box<LuaType>,
        value: Box<LuaType>,
    },
    Function(FunctionSignatureShort),
    /// An instantiation of a generic class, i.e. `Handle<Image>`
    Generic {
        name: String,
        args: Vec<LuaType>,
    },
    Literal(String), // for literal types, e.g., '"left"'
    Any,
}

#[derive(Debug, Clone, Serialize)]
pub struct FunctionSignatureShort {
    pub parameters: Vec<(String, LuaType)>,
    pub return_type: Box<LuaType>,
}

// Function-related definitions
/// Represents a function parameter in Lua Language Server annotations.
///
/// # Examples
/// ```lua
/// ---@param name string            -- Required parameter
/// ---@param age? number             -- Optional parameter
/// ---@param callback fun(): nil    -- Function parameter
/// ---@param ... string             -- Variadic parameter
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct FunctionParam {
    pub name: String,
    pub ty: LuaType,
    pub variadic: bool,
    pub optional: bool,
    pub description: Option<String>,
}

impl FunctionParam {
    pub fn new(
        name: String,
        ty: LuaType,
        optional: bool,
        description: Option<String>,
    ) -> FunctionParam {
        Self {
            name,
            variadic: matches!(ty, LuaType::Variadic(_)),
            ty,
            optional,
            description,
        }
    }
}

/// Represents a function signature with comprehensive annotation support.
///
/// # Examples
/// ```lua
/// ---@generic T                    -- Generic function
/// ---@param name string            -- Parameters
/// ---@param age? number
/// ---@return string                -- Return types
/// ---@return number?
/// ---@overload fun(name: string): string  -- Function overloads
/// function getName(name, age) end
/// ```
#[derive(Debug, Clone, Serialize, Default)]
pub struct FunctionSignature {
    pub name: String,
    pub params: Vec<FunctionParam>,
    pub returns: Vec<LuaType>,
    pub overloads: Vec<FunctionSignature>,
    pub generics: Vec<String>,
    pub documentation: Option<String>,
    pub has_self: bool,
}

// Class-related definitions
/// Represents a class field with type and optional status.
///
/// # Examples
/// ```lua
/// ---@class Player
/// ---@field name string              -- Required public field
/// ---@field age? number              -- Optional field
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct ClassField {
    pub name: String,
    pub ty: LuaType,
    pub optional: bool,
    pub description: Option<String>,
}

// Operator-related definitions
/// Lua metamethod operators supported by the language server.
///
/// These correspond to Lua metamethods that can be overloaded in classes.
///
/// # Examples
/// ```lua
/// ---@class Vector
/// ---@operator add(Vector): Vector   -- Overload + operator
/// ---@operator unm: Vector           -- Overload unary - operator
/// ---@operator call(number): Vector  -- Overload () operator
/// ---@operator len: number           -- Overload # operator
/// ```
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LuaOperatorKind {
    Add, // +
    Sub, // -
    Mul, // *
    Div, // /
    Mod, // %
    Pow, // ^
    Unm, // unary -
    Len, // #
}

/// Represents an operator overload for a class.
///
/// # Examples
/// ```lua
/// ---@class Vector
/// ---@operator add(Vector): Vector   -- Binary operator with parameter
/// ---@operator unm: Vector           -- Unary operator without parameter
/// ---@operator call(...): Vector     -- Call operator with variadic parameters
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct LuaOperator {
    pub operation: LuaOperatorKind, // e.g., "add", "unm", "call"
    pub param_type: Option<LuaType>,
    pub return_type: LuaType,
}

/// Represents a Lua class with inheritance, fields, operators, and generic support.
///
/// Classes can have inheritance, generic parameters, fields,
/// operator overloads, and comprehensive documentation.
///
/// # Examples
/// ```lua
/// ---@class Vector<T>           -- Generic class
/// ---@field x number           -- Public field
/// ---@operator add(Vector<T>): Vector<T>  -- Operator overload
///
/// ---@class Point : Vector<number>  -- Inheritance
/// ---@field z number                -- Additional field
/// ```
#[derive(Debug, Clone, Serialize, Default)]
pub struct LuaClass {
    pub name: String,
    pub exact: bool,
    pub parents: Vec<LuaType>,
    pub fields: Vec<ClassField>,
    pub generics: Vec<String>,
    pub operators: Vec<LuaOperator>,
    pub documentation: Option<String>,
}

/// Represents a local/global
//////
/// # Examples
/// ```lua
/// ---@type MyType
/// MyType = {}
///
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct TypeInstance {
    pub name: String,
    pub definition: LuaType,
    pub description: Option<String>,
}

// Module and file-level definitions
/// Represents a module or meta file
///
/// A module contains classes, type aliases, functions, enums, and other declarations.
/// Can be marked as a meta file for special handling by the language server.
///
/// # Examples
/// ```lua
/// ---@meta
/// ---@module "mymodule"
///
/// ---@class MyClass
/// local MyClass = {}
///
/// ---@type string
/// local version = "1.0.0"
///
/// return MyClass
/// ```
#[derive(Debug, Clone, Serialize, Default)]
pub struct LuaModule {
    pub name: String,
    /// The Lua expression of the table the class's functions are defined on, i.e. `Vec3` for `math.Vec3`, or `MyEnum.Variant`
    pub table: String,
    /// The namespace the module belongs to, which decides the file it is written to. Empty for the root namespace
    #[serde(skip)]
    pub namespace: String,
    pub class: Option<LuaClass>,
    pub globals: Vec<TypeInstance>,
    pub functions: Vec<FunctionSignature>,
    pub documentation: Option<String>,
    pub is_meta: bool,
    /// If set, the class only describes a shape, i.e. a table argument, and no table is declared for it
    pub type_only: bool,
    /// Aliases declared after the class, i.e. `---@alias math.Vec3.Type math.Vec3.Static | Type<math.Vec3>`
    pub aliases: Vec<TypeInstance>,
}

/// Represents a Lua definition file
///
/// Contains all modules of a complete Lua type definition file.
/// Used to generate `.lua` files with proper annotations for the Lua Language Server.
///
/// # Examples
/// ```lua
/// ---@meta
///
/// ---@class MyClass
/// local MyClass = {}
///
/// return MyClass
/// ```
#[derive(Debug, Clone, Serialize, Default)]
pub struct LuaDefinitionFile {
    pub modules: Vec<LuaModule>,
}
