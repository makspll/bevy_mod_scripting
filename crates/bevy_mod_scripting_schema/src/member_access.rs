//! Which members scripts may read or write, declared per type as [`ReflectMemberAccess`] type data.
//!
//! Reflection reaches every field, private ones too, so fields guarding an invariant are marked here:
//! ```text
//! registry
//!     .get_mut(TypeId::of::<Player>())
//!     .unwrap()
//!     .insert(ReflectMemberAccess::default().field_named("secret", MemberAccess::HIDDEN));
//! ```
//! Type data works for types of other crates too, where an attribute can't be added.

/// Whether scripts may read and write a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberAccess {
    /// Scripts may read it
    pub readable: bool,
    /// Scripts may write it
    pub writable: bool,
}

impl MemberAccess {
    /// Readable and writable, every member's default
    pub const READ_WRITE: Self = Self {
        readable: true,
        writable: true,
    };
    /// Readable only
    pub const READ_ONLY: Self = Self {
        readable: true,
        writable: false,
    };
    /// Neither readable nor writable
    pub const HIDDEN: Self = Self {
        readable: false,
        writable: false,
    };
}

/// A member [`ReflectMemberAccess`] declares access for, as reflection names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclaredMember {
    /// A struct field, or a struct variant's field (in every variant having it)
    Named(&'static str),
    /// A tuple field, or a tuple variant's field (in every variant having it), 0-based
    Indexed(u32),
}

/// Type data: the access of some fields of the type, the others keep [`MemberAccess::READ_WRITE`]. A field's access
/// covers everything reached through it (`player.inventory[0].count` for `inventory`). Applied by the
/// [`reflection`](crate::sources::reflection) source, and checked against the type's `bevy_mod_scripting_ffi` overlay
/// by the [`layouts`](crate::sources::layouts) source.
#[derive(Clone, Debug, Default)]
pub struct ReflectMemberAccess {
    /// In declaration order, a later declaration of the same member wins
    pub members: Vec<(DeclaredMember, MemberAccess)>,
}

impl ReflectMemberAccess {
    /// Declares the access of the field named `field_name`.
    pub fn field_named(mut self, field_name: &'static str, access: MemberAccess) -> Self {
        self.members
            .push((DeclaredMember::Named(field_name), access));
        self
    }

    /// Declares the access of tuple field `field_index`.
    pub fn field_at(mut self, field_index: u32, access: MemberAccess) -> Self {
        self.members
            .push((DeclaredMember::Indexed(field_index), access));
        self
    }
}
