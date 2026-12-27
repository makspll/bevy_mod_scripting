---@meta
---@module "HoldsOpaqueType"


---@class ladfile_builder.HoldsOpaqueType.Functions
--- The functions of `ladfile_builder.HoldsOpaqueType`, on its values and its type alike.
local HoldsOpaqueType = {}

---@param arg1 ladfile_builder.HoldsOpaqueType
---@param arg2 ladfile_builder.OpaqueGenericType<integer>
---@return ladfile_builder.OpaqueGenericType<integer>
function HoldsOpaqueType.swap_generic(arg1,arg2) end



---@class ladfile_builder.HoldsOpaqueType : ReflectReference,ladfile_builder.HoldsOpaqueType.Functions
---  I hold an instantiation of a generic type
---@field  generic? ladfile_builder.OpaqueGenericType<integer>




---@class ladfile_builder.HoldsOpaqueType.Static : ladfile_builder.HoldsOpaqueType.Functions,Type<ladfile_builder.HoldsOpaqueType>
--- The type `ladfile_builder.HoldsOpaqueType` in its namespace, see `ladfile_builder.HoldsOpaqueType.Type`.

--- The type `ladfile_builder.HoldsOpaqueType`, as `import_namespace` and `world.get_type_by_name` give it.
---@alias ladfile_builder.HoldsOpaqueType.Type ladfile_builder.HoldsOpaqueType.Static | Type<ladfile_builder.HoldsOpaqueType>



---@class ladfile_builder.PlainStructType.Functions
--- The functions of `ladfile_builder.PlainStructType`, on its values and its type alike.
local PlainStructType = {}

---@param arg1 ladfile_builder.PlainStructType
---@param arg2 integer
---@return ladfile_builder.PlainStructType
function PlainStructType.plain_struct_function(arg1,arg2) end



---@class ladfile_builder.PlainStructType : ReflectReference,ladfile_builder.PlainStructType.Functions
---  I am a simple plain struct type
---@field  int_field? integer




---@class ladfile_builder.PlainStructType.Static : ladfile_builder.PlainStructType.Functions,Type<ladfile_builder.PlainStructType>
--- The type `ladfile_builder.PlainStructType` in its namespace, see `ladfile_builder.PlainStructType.Type`.

--- The type `ladfile_builder.PlainStructType`, as `import_namespace` and `world.get_type_by_name` give it.
---@alias ladfile_builder.PlainStructType.Type ladfile_builder.PlainStructType.Static | Type<ladfile_builder.PlainStructType>



---@class ladfile_builder.GenericStructType.usize.Functions
--- The functions of `ladfile_builder.GenericStructType.usize`, on its values and its type alike.
local GenericStructType_usize = {}

---@param ref_ ReflectReference
--- I am some docs for argument 1
---@param list string[]
--- I am some docs for argument 2
---@param option_vec_ref_wrapper? ladfile_builder.EnumType[] | nil
--- I am some docs for argument 3
---@return integer
function GenericStructType_usize.hello_world(ref_,list,option_vec_ref_wrapper) end



---@class ladfile_builder.GenericStructType.usize : ReflectReference,ladfile_builder.GenericStructType.usize.Functions
---  I am a struct
---@field  field? integer
---@field  field2? integer




---@class ladfile_builder.GenericStructType.usize.Static : ladfile_builder.GenericStructType.usize.Functions,Type<ladfile_builder.GenericStructType.usize>
--- The type `ladfile_builder.GenericStructType.usize` in its namespace, see `ladfile_builder.GenericStructType.usize.Type`.

--- The type `ladfile_builder.GenericStructType.usize`, as `import_namespace` and `world.get_type_by_name` give it.
---@alias ladfile_builder.GenericStructType.usize.Type ladfile_builder.GenericStructType.usize.Static | Type<ladfile_builder.GenericStructType.usize>



---@class ladfile_builder.EnumType.Functions
--- The functions of `ladfile_builder.EnumType`, on its values and its type alike.
local EnumType = {}



---@class ladfile_builder.EnumType : ReflectReference,ladfile_builder.EnumType.Functions




---@class ladfile_builder.EnumType.Static : ladfile_builder.EnumType.Functions,Type<ladfile_builder.EnumType>
--- The type `ladfile_builder.EnumType` in its namespace, see `ladfile_builder.EnumType.Type`.
---@field  Unit ladfile_builder.EnumType.Unit
---@field  Struct ladfile_builder.EnumType.Struct
---@field  TupleStruct ladfile_builder.EnumType.TupleStruct

--- The type `ladfile_builder.EnumType`, as `import_namespace` and `world.get_type_by_name` give it.
---@alias ladfile_builder.EnumType.Type ladfile_builder.EnumType.Static | Type<ladfile_builder.EnumType>



---@class ladfile_builder.EnumType.Unit : ladfile_builder.EnumType,Variant
--- The `Unit` variant of `ladfile_builder.EnumType`.
EnumType.Unit = {}



---@class ladfile_builder.EnumType.Struct : ladfile_builder.EnumType,Variant
--- The `Struct` variant of `ladfile_builder.EnumType`.
EnumType.Struct = {}



---@class ladfile_builder.EnumType.TupleStruct : ladfile_builder.EnumType,Variant
--- The `TupleStruct` variant of `ladfile_builder.EnumType`.
EnumType.TupleStruct = {}



---@class ladfile_builder.TupleStructType.Functions
--- The functions of `ladfile_builder.TupleStructType`, on its values and its type alike.
local TupleStructType = {}



---@class ladfile_builder.TupleStructType : ReflectReference,ladfile_builder.TupleStructType.Functions
---  I am a tuple test type
---@field  [1] integer
---@field  [2] string




---@class ladfile_builder.TupleStructType.Static : ladfile_builder.TupleStructType.Functions,Type<ladfile_builder.TupleStructType>
--- The type `ladfile_builder.TupleStructType` in its namespace, see `ladfile_builder.TupleStructType.Type`.

--- The type `ladfile_builder.TupleStructType`, as `import_namespace` and `world.get_type_by_name` give it.
---@alias ladfile_builder.TupleStructType.Type ladfile_builder.TupleStructType.Static | Type<ladfile_builder.TupleStructType>



---@class ladfile_builder.UnitType.Functions
--- The functions of `ladfile_builder.UnitType`, on its values and its type alike.
local UnitType = {}



---@class ladfile_builder.UnitType : ReflectReference,ladfile_builder.UnitType.Functions
---  I am a unit test type




---@class ladfile_builder.UnitType.Static : ladfile_builder.UnitType.Functions,Type<ladfile_builder.UnitType>
--- The type `ladfile_builder.UnitType` in its namespace, see `ladfile_builder.UnitType.Type`.

--- The type `ladfile_builder.UnitType`, as `import_namespace` and `world.get_type_by_name` give it.
---@alias ladfile_builder.UnitType.Type ladfile_builder.UnitType.Static | Type<ladfile_builder.UnitType>



---@class ladfile_builder.OpaqueGenericType<T> : ReflectReference
--- I am the documentation of a generic type.
---@field  value? T




---@class (exact) ladfile_builder.OptionsStruct.Fields
--- The fields of `OptionsStruct`, keyed by name. Optional fields can be left out.
---@field  name string
---@field  callback? (fun(arg1: integer): boolean) | nil
---@field  amount? ladfile_builder.AmountEnum | nil
---@field  [any] 'never'




--- How much, by name or exactly
---@alias ladfile_builder.AmountEnum "First" | "SecondVariant" | integer



---@class namespace.ladfile_builder
--- The `ladfile_builder` namespace, as returned by `import_namespace("ladfile_builder")`.
---@field  EnumType ladfile_builder.EnumType.Type
---@field  GenericStructType ladfile_builder.GenericStructType.usize.Type
---@field  HoldsOpaqueType ladfile_builder.HoldsOpaqueType.Type
---@field  PlainStructType ladfile_builder.PlainStructType.Type
---@field  TupleStructType ladfile_builder.TupleStructType.Type
---@field  UnitType ladfile_builder.UnitType.Type
---@field  map table<string, string | integer>
---@field  my_non_static_instance ladfile_builder.UnitType[]
---@field  my_static_instance ladfile_builder.GenericStructType.usize
local namespace_ladfile_builder = {}


