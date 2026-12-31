//! Dynamic scheduling from scripts

use ::{
    bevy_app::{
        First, FixedFirst, FixedLast, FixedMain, FixedPostUpdate, FixedPreUpdate, FixedUpdate,
        Last, PostStartup, PostUpdate, PreStartup, PreUpdate, RunFixedMainLoop, Startup, Update,
    },
    bevy_ecs::schedule::ScheduleLabel,
};
use bevy_ecs::resource::Resource;
use bevy_system_reflection::ReflectSchedule;
use parking_lot::RwLock;
use std::sync::Arc;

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
    /// in order of registration, a label type can have many schedules, i.e. `OnEnter(State::A)` and `OnEnter(State::B)`
    schedules: Vec<ReflectSchedule>,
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

    /// Retrieves a schedule by its label as it's debug printed, i.e. `Update` or `OnEnter(Playing)`, or by its type's name.
    ///
    /// The first registered one if there are many.
    pub fn get_schedule_by_name(&self, name: &str) -> Option<&ReflectSchedule> {
        self.schedules
            .iter()
            .find(|schedule| format!("{:?}", schedule.label()) == name)
            .or_else(|| {
                self.schedules
                    .iter()
                    .find(|schedule| schedule.identifier() == name || schedule.type_path() == name)
            })
    }

    /// Registers a schedule
    pub fn register<T: ScheduleLabel + 'static>(&mut self, label: T) -> &mut Self {
        let schedule = ReflectSchedule::from_label(label);
        if !self.contains(*schedule.label()) {
            self.schedules.push(schedule);
        }
        self
    }

    /// Retrieves the given schedule
    pub fn get(&self, label: impl ScheduleLabel) -> Option<&ReflectSchedule> {
        let label = label.intern();
        self.schedules
            .iter()
            .find(|schedule| *schedule.label() == label)
    }

    /// Checks if the given schedule is contained
    pub fn contains(&self, label: impl ScheduleLabel) -> bool {
        self.get(label).is_some()
    }

    /// Creates an iterator over all schedules, in order of registration
    pub fn iter(&self) -> impl Iterator<Item = &ReflectSchedule> {
        self.schedules.iter()
    }
}

#[cfg(test)]
mod tests {
    use bevy_ecs::{schedule::SystemKey, system::IntoSystem};
    use bevy_system_reflection::ReflectSystem;

    use super::*;

    #[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
    struct OnEnter<S: Send + Sync + Clone + Eq + std::hash::Hash + std::fmt::Debug + 'static>(S);

    #[test]
    fn schedules_with_the_same_label_type_are_separate() {
        let mut registry = ScheduleRegistry::default();
        registry.register(OnEnter(1)).register(OnEnter(2));

        for (name, label) in [
            ("OnEnter(1)", OnEnter(1)),
            ("OnEnter(2)", OnEnter(2)),
            ("OnEnter", OnEnter(1)),
        ] {
            let schedule = registry.get_schedule_by_name(name).unwrap();
            assert_eq!(*schedule.label(), label.intern(), "{name}");
        }
    }

    #[test]
    fn test_schedule_registry() {
        let mut registry = ScheduleRegistry::default();
        registry.register(Update);

        assert!(registry.contains(Update));

        let schedule = registry.get(Update).unwrap();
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
