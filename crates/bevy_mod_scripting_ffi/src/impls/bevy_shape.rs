//! Overlays over `bevy_shape` types.

use bevy_math::{Dir2, Dir3};
use bevy_shape::{Aabb2d, Aabb3d, BoundingCircle, BoundingSphere, Circle, Ray2d, Ray3d, Sphere};
use glam::{Vec2, Vec3, Vec3A};

use crate::unsafe_c_overlay;

unsafe_c_overlay! {
    // SAFETY: a public `f32`, any value valid
    #[probe(Circle { radius: 1.1 })]
    Circle as CircleC {
        #[probe = 1.1] radius: f32,
    }
}

unsafe_c_overlay! {
    // SAFETY: as `Circle`
    #[probe(Sphere { radius: 1.1 })]
    Sphere as SphereC {
        #[probe = 1.1] radius: f32,
    }
}

unsafe_c_overlay! {
    // SAFETY: public fields; `direction` is read-only through `Dir2`
    #[probe(Ray2d { origin: Vec2::new(1.1, 2.2), direction: Dir2::NORTH_EAST })]
    Ray2d as Ray2dC {
        #[probe = Vec2::new(1.1, 2.2)] origin: Vec2,
        #[probe = Dir2::NORTH_EAST] direction: Dir2,
    }
}

unsafe_c_overlay! {
    // SAFETY: public fields; `direction` is read-only through `Dir3`
    #[probe(Ray3d { origin: Vec3::new(1.1, 2.2, 3.3), direction: Dir3::ALL_VERTICES[0] })]
    Ray3d as Ray3dC {
        #[probe = Vec3::new(1.1, 2.2, 3.3)] origin: Vec3,
        #[probe = Dir3::ALL_VERTICES[0]] direction: Dir3,
    }
}

unsafe_c_overlay! {
    // SAFETY: public fields, any values valid
    #[probe(Aabb2d { min: Vec2::new(1.1, 2.2), max: Vec2::new(3.3, 4.4) })]
    Aabb2d as Aabb2dC {
        #[probe = Vec2::new(1.1, 2.2)] min: Vec2,
        #[probe = Vec2::new(3.3, 4.4)] max: Vec2,
    }
}

unsafe_c_overlay! {
    // SAFETY: as `Aabb2d`
    #[probe(Aabb3d { min: Vec3A::new(1.1, 2.2, 3.3), max: Vec3A::new(4.4, 5.1, 6.6) })]
    Aabb3d as Aabb3dC {
        #[probe = Vec3A::new(1.1, 2.2, 3.3)] min: Vec3A,
        #[probe = Vec3A::new(4.4, 5.1, 6.6)] max: Vec3A,
    }
}

unsafe_c_overlay! {
    // SAFETY: public fields, any values valid
    #[probe(BoundingCircle { center: Vec2::new(1.1, 2.2), circle: Circle { radius: 3.3 } })]
    BoundingCircle as BoundingCircleC {
        #[probe = Vec2::new(1.1, 2.2)] center: Vec2,
        #[probe = Circle { radius: 3.3 }] circle: Circle,
    }
}

unsafe_c_overlay! {
    // SAFETY: as `BoundingCircle`
    #[probe(BoundingSphere { center: Vec3A::new(1.1, 2.2, 3.3), sphere: Sphere { radius: 4.4 } })]
    BoundingSphere as BoundingSphereC {
        #[probe = Vec3A::new(1.1, 2.2, 3.3)] center: Vec3A,
        #[probe = Sphere { radius: 4.4 }] sphere: Sphere,
        #[pad] _p0: [u8; 12],
    }
}
