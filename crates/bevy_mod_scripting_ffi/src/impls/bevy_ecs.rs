//! Overlays over `bevy_ecs` types.

use core::num::NonZeroU32;

use bevy_ecs::entity::Entity;

use crate::unsafe_c_overlay;

/// The probe: generation `0x11223344`, stored index `0x55667788` (`from_bits` takes the stored bits, the index is
/// `0x55667788 ^ u32::MAX`).
const ENTITY: Entity = Entity::from_bits(0x1122_3344_5566_7788);
const INDEX: NonZeroU32 = NonZeroU32::new(0x5566_7788).unwrap();

// `Entity` orders its fields by endianness, so that its bits are `generation << 32 | index` either way
#[cfg(target_endian = "little")]
unsafe_c_overlay! {
    // SAFETY: `EntityIndex` is a `repr(transparent)` `nonmax::NonMaxU32`, itself a `repr(transparent)` `NonZeroU32`
    // holding `index ^ u32::MAX`, so every `NonZeroU32` is a valid index. `EntityGeneration` is a `repr(transparent)`
    // `u32`, every value valid
    #[probe(ENTITY)]
    Entity as EntityC {
        #[opaque] #[probe = INDEX] index: NonZeroU32,
        #[opaque] #[probe = 0x1122_3344] generation: u32,
    }
}

#[cfg(target_endian = "big")]
unsafe_c_overlay! {
    // SAFETY: as on little-endian
    #[probe(ENTITY)]
    Entity as EntityC {
        #[opaque] #[probe = 0x1122_3344] generation: u32,
        #[opaque] #[probe = INDEX] index: NonZeroU32,
    }
}

#[cfg(target_endian = "little")]
unsafe_c_overlay! {
    // SAFETY: niche-filled, `None` is the invalid index (checked)
    enum Option<Entity> as OptionEntityC {
        #[tag] tag: [u8; 4],
        #[untagged]
        #[probe(Some(ENTITY))]
        Some { #[probe = ENTITY] _0: Entity },
        None {},
    }
}

#[cfg(target_endian = "big")]
unsafe_c_overlay! {
    // SAFETY: niche-filled, `None` is the invalid index after the generation (checked)
    enum Option<Entity> as OptionEntityC {
        #[pad] _p0: [u8; 4],
        #[tag] tag: [u8; 4],
        #[untagged]
        #[probe(Some(ENTITY))]
        Some { #[probe = ENTITY] _0: Entity },
        None {},
    }
}
