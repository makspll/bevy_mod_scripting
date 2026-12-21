//! Dynamic scheduling from scripts

use ::{
    bevy_app::{
        First, FixedFirst, FixedLast, FixedMain, FixedPostUpdate, FixedPreUpdate, FixedUpdate,
        Last, PostStartup, PostUpdate, PreStartup, PreUpdate, RunFixedMainLoop, Startup, Update,
    },
    bevy_ecs::schedule::ScheduleLabel,
};
use bevy_ecs::resource::Resource;
use bevy_platform::collections::HashMap;
use bevy_system_reflection::ReflectSchedule;
use parking_lot::RwLock;
use std::{any::TypeId, sync::Arc};
#[derive(Default, Clone, Resource)]
/// A Send + Sync registry of bevy schedules.
pub struct AppScheduleRegistry(Arc<RwLock<ScheduleRegistry>>);

impl AppScheduleRegistry {
    /// Reads the schedule registry.
    pub fn read(&self) -> parking_lot::RwLockReadGuard<'_, ScheduleRegistry> {
        self.0.read()
    }

    /// Writes to the schedule registry.
    pub fn write(&self) -> parking_lot::RwLockWriteGuard<'_, ScheduleRegistry> {
        self.0.write()
    }

    /// Creates a new schedule registry pre-populated with default bevy schedules.
    pub fn new() -> Self {
        Self(Arc::new(RwLock::new(ScheduleRegistry::new())))
    }
}

#[derive(Default)]
/// A registry of bevy schedules.
pub struct ScheduleRegistry {
    schedules: HashMap<TypeId, ReflectSchedule>,
}

#[profiling::all_functions]
impl ScheduleRegistry {
    /// Creates a new schedule registry containing all default bevy schedules.
    pub fn new() -> Self {
        let mut self_ = Self::default();
        self_
            .register(Update)
            .register(First)
            .register(PreUpdate)
            .register(RunFixedMainLoop)
            .register(PostUpdate)
            .register(Last)
            .register(PreStartup)
            .register(Startup)
            .register(PostStartup)
            .register(FixedMain)
            .register(FixedFirst)
            .register(FixedPreUpdate)
            .register(FixedUpdate)
            .register(FixedPostUpdate)
            .register(FixedLast);
        self_
    }

    /// Retrieves a schedule by name
    pub fn get_schedule_by_name(&self, name: &str) -> Option<&ReflectSchedule> {
        self.schedules.iter().find_map(|(_, schedule)| {
            (schedule.identifier() == name || schedule.type_path() == name).then_some(schedule)
        })
    }

    /// Registers a schedule
    pub fn register<T: ScheduleLabel + 'static>(&mut self, label: T) -> &mut Self {
        let schedule = ReflectSchedule::from_label(label);
        self.schedules.insert(TypeId::of::<T>(), schedule);
        self
    }

    /// Retrieves the given schedule
    pub fn get(&self, type_id: TypeId) -> Option<&ReflectSchedule> {
        self.schedules.get(&type_id)
    }

    /// Retrieves the given schedule mutably
    pub fn get_mut(&mut self, type_id: TypeId) -> Option<&mut ReflectSchedule> {
        self.schedules.get_mut(&type_id)
    }

    /// Checks if the given schedule is contained
    pub fn contains(&self, type_id: TypeId) -> bool {
        self.schedules.contains_key(&type_id)
    }

    /// Creates an iterator over all schedules
    pub fn iter(&self) -> impl Iterator<Item = (&TypeId, &ReflectSchedule)> {
        self.schedules.iter()
    }

    /// Creates an iterator over all schedules mutably
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&TypeId, &mut ReflectSchedule)> {
        self.schedules.iter_mut()
    }
}

#[cfg(test)]
#[allow(
    dead_code,
    unused_imports,
    reason = "tests are there but not working currently"
)]
mod tests {
    // use crate::config::{GetPluginThreadConfig, ScriptingPluginConfiguration};
    use ::{
        bevy_app::{App, Plugin, Update},
        bevy_ecs::{
            entity::Entity,
            schedule::{NodeId, Schedules, SystemKey},
            system::IntoSystem,
        },
        bevy_system_reflection::ReflectSystem,
        std::{cell::OnceCell, rc::Rc},
    };

    // use test_utils::make_test_plugin;

    use super::*;

    #[test]
    fn test_schedule_registry() {
        let mut registry = ScheduleRegistry::default();
        registry.register(Update);

        assert!(registry.contains(TypeId::of::<Update>()));

        let schedule = registry.get(TypeId::of::<Update>()).unwrap();
        assert_eq!(schedule.identifier(), "Update");
        assert_eq!(schedule.type_path(), std::any::type_name::<Update>());
        assert_eq!(
            registry
                .get_schedule_by_name("Update")
                .unwrap()
                .identifier(),
            "Update"
        );
    }

    fn test_system_generic<T>() {}
    fn test_system() {}

    #[test]
    fn test_reflect_system_names() {
        let system = IntoSystem::into_system(test_system_generic::<String>);
        let system = ReflectSystem::from_system(&system, SystemKey::default());

        assert_eq!(system.identifier(), "test_system_generic");
        assert_eq!(
            system.path(),
            "bevy_mod_scripting_bindings::schedule::tests::test_system_generic<alloc::string::String>"
        );

        let system = IntoSystem::into_system(test_system);
        let system = ReflectSystem::from_system(&system, SystemKey::default());

        assert_eq!(system.identifier(), "test_system");
        assert_eq!(
            system.path(),
            "bevy_mod_scripting_bindings::schedule::tests::test_system"
        );
    }

}
