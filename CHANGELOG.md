# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.25.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.24.0...v0.25.0) - 2026-12-31

### Added

- [**breaking**] Split bindings crate into `call`, `value` and `reference`, remove `ScriptValue` fallbacks in the call protocol, use mlua-sys only, and improve perf 2x ([#812](https://github.com/makspll/bevy_mod_scripting/pull/812))
- add measured layout source to schema crate, and wire up new step reflection machinery ([#811](https://github.com/makspll/bevy_mod_scripting/pull/811))
- Add registry for ffi type layouts in schema crate ([#810](https://github.com/makspll/bevy_mod_scripting/pull/810))
- bevy type overlays (bevy_mod_scripting_ffi) ([#784](https://github.com/makspll/bevy_mod_scripting/pull/784))
- niche enum overlays (bevy_mod_scripting_ffi) ([#783](https://github.com/makspll/bevy_mod_scripting/pull/783))
- enum overlays (bevy_mod_scripting_ffi) ([#781](https://github.com/makspll/bevy_mod_scripting/pull/781))
- C overlays over foreign types (bevy_mod_scripting_ffi) ([#778](https://github.com/makspll/bevy_mod_scripting/pull/778))
- engine scenario benchmarks ([#773](https://github.com/makspll/bevy_mod_scripting/pull/773))
- LuaJIT FFI for math natives ([#767](https://github.com/makspll/bevy_mod_scripting/pull/767))
- [**breaking**] typed script arguments: functions, names and plain data (ScriptData) ([#736](https://github.com/makspll/bevy_mod_scripting/pull/736))
- [**breaking**] remove the Rhai backend, add a Rune backend ([#640](https://github.com/makspll/bevy_mod_scripting/pull/640))
- Bevy 0.20 ([#554](https://github.com/makspll/bevy_mod_scripting/pull/554))
- [**breaking**] bevy 0.18 ([#507](https://github.com/makspll/bevy_mod_scripting/pull/507))
- Don't panic! ([#216](https://github.com/makspll/bevy_mod_scripting/pull/216))
- Improvements to BMS in multi-language context ([#194](https://github.com/makspll/bevy_mod_scripting/pull/194))
- complete plugin re-write

### Changed

- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md
- changed readme.md

### Fixed

- restore query:iter(), removed with the LuaJIT FFI revert ([#786](https://github.com/makspll/bevy_mod_scripting/pull/786))
- sync bencher plots after every benchmark job published ([#774](https://github.com/makspll/bevy_mod_scripting/pull/774))
- stay under bencher's plot limit ([#768](https://github.com/makspll/bevy_mod_scripting/pull/768))
- bencher-migrate archives PR-only new names instead of deleting them ([#752](https://github.com/makspll/bevy_mod_scripting/pull/752))
- *(xtask)* bencher-migrate deletes new names published only by PR runs ([#751](https://github.com/makspll/bevy_mod_scripting/pull/751))
- bump `bevy` to 0.15.1 ([#241](https://github.com/makspll/bevy_mod_scripting/pull/241))
- Added new version to readme.md ([#164](https://github.com/makspll/bevy_mod_scripting/pull/164))
- fix doctests
- fix link and add changelog entry
- fix tealr versions and add reccomended install command
- fixed doctests
- fixed examples
- fixed examples
- fix doctests
- fixed doctests

### Other

- create bevy_mod_scripting_schema
- Update main.rs
- native handles to components ([#749](https://github.com/makspll/bevy_mod_scripting/pull/749))
- fields of references are found from type info ([#748](https://github.com/makspll/bevy_mod_scripting/pull/748))
- unary operators of references without ScriptValues ([#746](https://github.com/makspll/bevy_mod_scripting/pull/746))
- typed calls for every function, native math values in Lua and Rune ([#742](https://github.com/makspll/bevy_mod_scripting/pull/742))
- hand script functions back to their language without a Rust round trip ([#740](https://github.com/makspll/bevy_mod_scripting/pull/740))
- read Lua values straight off the stack ([#720](https://github.com/makspll/bevy_mod_scripting/pull/720))
- convert Lua tables to script values in one pass ([#717](https://github.com/makspll/bevy_mod_scripting/pull/717))
- Bevy 0.15 Support ([#141](https://github.com/makspll/bevy_mod_scripting/pull/141))
- Migrate to bevy 0.14 ([#127](https://github.com/makspll/bevy_mod_scripting/pull/127))
- Fix Broken Example ([#123](https://github.com/makspll/bevy_mod_scripting/pull/123))
- Proxy derive macros, rustc plugin codegen, safety improvements ([#67](https://github.com/makspll/bevy_mod_scripting/pull/67))
- Add lua documentation link to readme.md ([#107](https://github.com/makspll/bevy_mod_scripting/pull/107))
- Update readme.md ([#101](https://github.com/makspll/bevy_mod_scripting/pull/101))
- Bump tealr & mlua versions ([#96](https://github.com/makspll/bevy_mod_scripting/pull/96))
- Add Bevy 0.11 support ([#63](https://github.com/makspll/bevy_mod_scripting/pull/63))
- Add fallback logo image pointing to github ([#58](https://github.com/makspll/bevy_mod_scripting/pull/58))
- Bevy 0.10 support ([#47](https://github.com/makspll/bevy_mod_scripting/pull/47))
- Fix typos in readme.md ([#44](https://github.com/makspll/bevy_mod_scripting/pull/44))
- Update readme.md
- ignore test
- change test
- update readme and release files
- Add Rhai Bevy API ([#40](https://github.com/makspll/bevy_mod_scripting/pull/40))
- Update to 0.9.1 ([#38](https://github.com/makspll/bevy_mod_scripting/pull/38))
- change CI and doctests
- Fix broken example links
- change  readme.md
- Change readme.md
- make build sync with hot reloading teal
- update link
- update game_of_life and add video to readme
- game of life example complete
- Add prelude and some more cleanup
- readme links fix
- Merge branch 'main' of https://github.com/makspll/bevy_scripting into add_general_api
- change readme and remove old benches
- change  RluaAPIProvider to LuaAPIProvider and fix docstrings
- rename feature, small fixes, some env config
- Merge branch 'main' of https://github.com/makspll/bevy_scripting into switch_to_mlua_tealr
- change readme.md
- Fixed inconsistency in readme.md
- Update readme.md
- Update readme.md
- Merge pull request #8 from makspll/add_event_recipients
- add event recipient functionality
- Fixes to readme.md
- renamed crate to bevy_mod_scripting
- Update readme.md
- Update readme.md
- Update readme.md
- cleaned up readme.md
- added logo to readme
- typo
- cleaned up readme.md examples
- upgraded rlua callback arg type support
- formatting
- Merge branch 'main' of https://github.com/makspll/bevy_scripting into main
- Update readme.md
- implemented builder trait for app and changed example
- remove bs in docs
- updated readme.md
- added initial functionality

### Refactored

- [**breaking**] remove native values, keep typed calls ([#787](https://github.com/makspll/bevy_mod_scripting/pull/787))

## [0.24.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.23.0...v0.24.0) - 2026-11-12

### Added

- bump mlua -> 0.12 ([#706](https://github.com/makspll/bevy_mod_scripting/pull/706))
- *(ladfile)* split type tables from values in Lua, generic markers, a class per undeclared instantiation ([#684](https://github.com/makspll/bevy_mod_scripting/pull/684))
- *(ladfile)* container fields as T[] | ReflectReference, Time<()> as time.Time.Unit, strict LuaLS check ([#683](https://github.com/makspll/bevy_mod_scripting/pull/683))
- *(ladfile)* type registrations found by name, types are their registrations in Lua ([#680](https://github.com/makspll/bevy_mod_scripting/pull/680))
- *(ladfile)* readable generated binding docs in mdbook ([#679](https://github.com/makspll/bevy_mod_scripting/pull/679))
- *(bms)* type the references clocks, the primary window and states return ([#676](https://github.com/makspll/bevy_mod_scripting/pull/676))
- *(ladfile)* enum variants extend their enum in Lua, docgen testlib declares test types ([#673](https://github.com/makspll/bevy_mod_scripting/pull/673))
- *(ladfile)* type the asset functions of world by the asset type ([#670](https://github.com/makspll/bevy_mod_scripting/pull/670))
- *(ladfile)* [**breaking**] generic function signatures, so get_component returns the type it is given ([#668](https://github.com/makspll/bevy_mod_scripting/pull/668))
- *(ladfile)* [**breaking**] functions on generic types, in terms of their parameters ([#667](https://github.com/makspll/bevy_mod_scripting/pull/667))
- *(ladfile)* render the layouts of generic types in Lua and mdbook ([#666](https://github.com/makspll/bevy_mod_scripting/pull/666))
- *(ladfile)* [**breaking**] record instantiations of generic types on the generic type ([#665](https://github.com/makspll/bevy_mod_scripting/pull/665))
- *(ladfile)* [**breaking**] describe generic types, in terms of their parameters and by name ([#663](https://github.com/makspll/bevy_mod_scripting/pull/663))
- *(ladfile)* mark bundle and asset types in the type metadata ([#660](https://github.com/makspll/bevy_mod_scripting/pull/660))
- optional components, added/changed filters and disjoint queries ([#651](https://github.com/makspll/bevy_mod_scripting/pull/651))
- script system ordering by label/set and run conditions ([#650](https://github.com/makspll/bevy_mod_scripting/pull/650))
- read only script system parameters (+ access declaration fixes) ([#648](https://github.com/makspll/bevy_mod_scripting/pull/648))
- stabilise script systems (lifecycle, errors, soundness) ([#647](https://github.com/makspll/bevy_mod_scripting/pull/647))
- [**breaking**] remove the Rhai backend, add a Rune backend ([#640](https://github.com/makspll/bevy_mod_scripting/pull/640))
- [**breaking**] namespace members and builtins replace script globals ([#635](https://github.com/makspll/bevy_mod_scripting/pull/635))
- [**breaking**] document generic types in LAD files and the Lua declarations ([#631](https://github.com/makspll/bevy_mod_scripting/pull/631))
- [**breaking**] reach types through category namespaces instead of globals ([#629](https://github.com/makspll/bevy_mod_scripting/pull/629))
- [**breaking**] hand-written gizmos, animation, audio and state bindings ([#628](https://github.com/makspll/bevy_mod_scripting/pull/628))
- [**breaking**] hand-written sprite, text and ui bindings ([#627](https://github.com/makspll/bevy_mod_scripting/pull/627))
- [**breaking**] hand-written asset, camera and render bindings ([#626](https://github.com/makspll/bevy_mod_scripting/pull/626))
- [**breaking**] hand-written color, input and window bindings ([#625](https://github.com/makspll/bevy_mod_scripting/pull/625))
- [**breaking**] hand-written time and transform bindings ([#624](https://github.com/makspll/bevy_mod_scripting/pull/624))
- [**breaking**] hand-written ecs bindings, generic eq and clone ([#623](https://github.com/makspll/bevy_mod_scripting/pull/623))
- [**breaking**] hand-written math bindings ([#621](https://github.com/makspll/bevy_mod_scripting/pull/621))
- [**breaking**] remove the deprecated types global and short names in get_type_by_name ([#615](https://github.com/makspll/bevy_mod_scripting/pull/615))

### Fixed

- *(bms)* [**breaking**] Simplify scoping mechanisms within access maps, tidy up ([#704](https://github.com/makspll/bevy_mod_scripting/pull/704))
- [**breaking**] allocation claims don't hold across guards ([#701](https://github.com/makspll/bevy_mod_scripting/pull/701))
- [**breaking**] release world access claims on panic, tidy WorldAccessGuard ([#699](https://github.com/makspll/bevy_mod_scripting/pull/699))
- [**breaking**] script function equality and partial_reflect typo ([#697](https://github.com/makspll/bevy_mod_scripting/pull/697))
- don't hold the function registry lock while calling functions ([#700](https://github.com/makspll/bevy_mod_scripting/pull/700))
- cyclic lua tables overflow the stack ([#698](https://github.com/makspll/bevy_mod_scripting/pull/698))
- NonMaxU32 conversion from scripts is unsound ([#696](https://github.com/makspll/bevy_mod_scripting/pull/696))
- [**breaking**] harden type registrations and world accessors ([#695](https://github.com/makspll/bevy_mod_scripting/pull/695))
- [**breaking**] read assets immutably under a global claim ([#690](https://github.com/makspll/bevy_mod_scripting/pull/690))
- [**breaking**] make by-id reflect reference constructors unsafe ([#689](https://github.com/makspll/bevy_mod_scripting/pull/689))
- [**breaking**] tie script argument borrows to the call scope ([#693](https://github.com/makspll/bevy_mod_scripting/pull/693))
- release access claims when *_and_then closures fail ([#687](https://github.com/makspll/bevy_mod_scripting/pull/687))
- only requeue callbacks targeting a specific script ([#688](https://github.com/makspll/bevy_mod_scripting/pull/688))
- keep Lua function return values intact ([#686](https://github.com/makspll/bevy_mod_scripting/pull/686))
- *(ladfile)* valid varargs, named unregistered types, NoTypeFunctions opt-out, check declarations with LuaLS ([#685](https://github.com/makspll/bevy_mod_scripting/pull/685))
- detachments wait for attachments whose script is still loading
- [**breaking**] deterministic script processing and callback order
- asset path tests on windows ([#639](https://github.com/makspll/bevy_mod_scripting/pull/639))

### Other

- release notes
- O(1) global access claims ([#702](https://github.com/makspll/bevy_mod_scripting/pull/702))
- [**breaking**] query results as plain lists ([#652](https://github.com/makspll/bevy_mod_scripting/pull/652))
- register the script's own names, add compound assignment and tuple fields ([#641](https://github.com/makspll/bevy_mod_scripting/pull/641))
- [**breaking**] delete allocator + other optimisations ([#637](https://github.com/makspll/bevy_mod_scripting/pull/637))
- [**breaking**] reduce script interop call overhead ([#636](https://github.com/makspll/bevy_mod_scripting/pull/636))

### Refactored

- [**breaking**] single-threaded AccessMap, remove dead world guard APIs ([#692](https://github.com/makspll/bevy_mod_scripting/pull/692))
- *(ladfile_builder)* document the asset functions of asset types as generics ([#677](https://github.com/makspll/bevy_mod_scripting/pull/677))
- refactor
- [**breaking**] merge attach/detach messages into ScriptLifecycleMessage
- [**breaking**] flat ThroughTypeInfo, ScriptType derive, richer LAD and shared backend visitor ([#633](https://github.com/makspll/bevy_mod_scripting/pull/633))
- [**breaking**] language-agnostic dispatch, type values and shared currying ([#632](https://github.com/makspll/bevy_mod_scripting/pull/632))

## [0.23.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.22.0...v0.23.0) - 2026-10-14

### Added

- script observers and script defined events, `<run/queue>_script_callback` added ([#612](https://github.com/makspll/bevy_mod_scripting/pull/612))
- [**breaking**] script namespaces, a shared type catalogue, import_namespace and export_namespace ([#611](https://github.com/makspll/bevy_mod_scripting/pull/611))
- insert_bundle and spawn_bundle for reflected Rust bundles ([#609](https://github.com/makspll/bevy_mod_scripting/pull/609))
- [**breaking**] add `run_script_callback` and `queue_script_callback` bindings, allowing scripts to call each other and return values flexibly ([#575](https://github.com/makspll/bevy_mod_scripting/pull/575))
- [**breaking**] language agnostic script callback runners ([#572](https://github.com/makspll/bevy_mod_scripting/pull/572))
- [**breaking**] describe constructors and enum variants in generated script definitions ([#566](https://github.com/makspll/bevy_mod_scripting/pull/566))
- shared `new` constructors on every type and enum variant referenced function lookups ([#564](https://github.com/makspll/bevy_mod_scripting/pull/564))
- support triggering `events` and sending `messages` from new script bindings ([#561](https://github.com/makspll/bevy_mod_scripting/pull/561))

### Fixed

- free the box allocation when inserting script components ([#608](https://github.com/makspll/bevy_mod_scripting/pull/608))
- [**breaking**] make nested script callbacks safe and error on context re-entry ([#569](https://github.com/makspll/bevy_mod_scripting/pull/569))
- always run `on_script_reloaded` after `on_script_loaded` ([#571](https://github.com/makspll/bevy_mod_scripting/pull/571))
- [**breaking**] Improve naming and consistency in processing pipeline related functions  ([#560](https://github.com/makspll/bevy_mod_scripting/pull/560))
- rare ordering bug in `Vec<T>` iteration from lua ([#558](https://github.com/makspll/bevy_mod_scripting/pull/558))

### Refactored

- [**breaking**] rename ScriptCallbackEvent to ScriptCallbackMessage ([#576](https://github.com/makspll/bevy_mod_scripting/pull/576))
- add `CurrentScriptAttachment::empty` for guards without a running script ([#573](https://github.com/makspll/bevy_mod_scripting/pull/573))
- name the type registration union and add instance and reserved function lookups ([#563](https://github.com/makspll/bevy_mod_scripting/pull/563))

## [0.22.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.21.1...v0.22.0) - 2026-10-11

### Added

- [**breaking**] Bevy 0.20
- Bevy 0.20 ([#554](https://github.com/makspll/bevy_mod_scripting/pull/554))

## [0.21.1](https://github.com/makspll/bevy_mod_scripting/compare/v0.21.0...v0.21.1) - 2026-10-10

### Fixed

- pin rhai dependency ([#553](https://github.com/makspll/bevy_mod_scripting/pull/553))

## [0.21.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.20.0...v0.21.0) - 2026-07-29

### Added

- bevy 0.19 ([#547](https://github.com/makspll/bevy_mod_scripting/pull/547))

## [0.20.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.19.0...v0.20.0) - 2026-06-24

### Added

- Add `ArgMeta` and `FromScript` derive macros, enable queueing callback immediately after attaching script ([#538](https://github.com/makspll/bevy_mod_scripting/pull/538))
- [**breaking**] extract `bevy_mod_scripting_world` decoupling world abstractions ([#529](https://github.com/makspll/bevy_mod_scripting/pull/529))
- implement variadics in bindings via `VariadicTuple` and add `ScriptValue::Tuple` ([#527](https://github.com/makspll/bevy_mod_scripting/pull/527))
- logging bindings (`info`, `warn`, `debug`, `trace`, `error`) ([#526](https://github.com/makspll/bevy_mod_scripting/pull/526))
- [**breaking**] Rename `Val`, `Ref`, `Mut`  ([#525](https://github.com/makspll/bevy_mod_scripting/pull/525))
- [**breaking**] ironing out script pipeline edge cases and observer overhaul ([#523](https://github.com/makspll/bevy_mod_scripting/pull/523))

### Fixed

- Use bevy_platform::time::Instant in the script pipeline ([#543](https://github.com/makspll/bevy_mod_scripting/pull/543))
- remove unnecessary print
- LLS generation for `self` parameters ([#540](https://github.com/makspll/bevy_mod_scripting/pull/540))
- breaking compilation, when `bevy_reflect`, `functions` feature is enabled ([#536](https://github.com/makspll/bevy_mod_scripting/pull/536))
- script component not syncing correctly when modified ([#534](https://github.com/makspll/bevy_mod_scripting/pull/534))
- Improve pipeline robustness, allow same frame attach + detach events. ([#533](https://github.com/makspll/bevy_mod_scripting/pull/533))
- script systems unable to be added when bevy debug feature is disabled ([#531](https://github.com/makspll/bevy_mod_scripting/pull/531))

## [0.19.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.18.0...v0.19.0) - 2026-01-25

### Added

- [**breaking**] bevy 0.18 ([#507](https://github.com/makspll/bevy_mod_scripting/pull/507))

## [0.18.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.17.0...v0.18.0) - 2026-01-25

### Added

- [**breaking**] Bevy 0.17 ([#498](https://github.com/makspll/bevy_mod_scripting/pull/498))

## [0.16.1](https://github.com/makspll/bevy_mod_scripting/compare/v0.16.0...v0.16.1) - 2025-11-06

### Added

- Lua definition file generation, ladfile re-work ([#497](https://github.com/makspll/bevy_mod_scripting/pull/497))
- add `ScriptPipelineState` system parameter and rust script loading example ([#494](https://github.com/makspll/bevy_mod_scripting/pull/494))
- add script asset path to function call context ([#493](https://github.com/makspll/bevy_mod_scripting/pull/493))
- add location information to function call context ([#492](https://github.com/makspll/bevy_mod_scripting/pull/492))
- Replace `ParsedPath` with custom `ReferencePath`, support `Map` and `Set` references with arbitrary types ([#491](https://github.com/makspll/bevy_mod_scripting/pull/491))
- registered callbacks via `register_callback`, and `bevy_mod_scripting_script` crate. ([#490](https://github.com/makspll/bevy_mod_scripting/pull/490))
- Asset references, `world.get_asset` and `world.has_asset` bindings ([#484](https://github.com/makspll/bevy_mod_scripting/pull/484))
- warn on duplicate globals ([#486](https://github.com/makspll/bevy_mod_scripting/pull/486))

## [0.16.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.15.1...v0.16.0) - 2025-09-22

### Added

- improve and formalize script processing pipeline ([#481](https://github.com/makspll/bevy_mod_scripting/pull/481))
- improved dynamic printing, adds `ReflectDisplayWithTypeInfo` for overriding opaque type printing ([#478](https://github.com/makspll/bevy_mod_scripting/pull/478))
- improve codegen crate calculation, separate bindings into crates ([#467](https://github.com/makspll/bevy_mod_scripting/pull/467))
- pre-expand generated codegen macros ([#462](https://github.com/makspll/bevy_mod_scripting/pull/462))

### Refactored

- extract `bevy_mod_scripting_asset` and `bevy_mod_scripting_display` crates, decouple concerns ([#477](https://github.com/makspll/bevy_mod_scripting/pull/477))
- extract `bevy_mod_scripting_asset` crate, simplify supported extensions logic ([#475](https://github.com/makspll/bevy_mod_scripting/pull/475))
- remove `HandlerCtxt`, wrap `ScriptContext<P>` in Arc ([#474](https://github.com/makspll/bevy_mod_scripting/pull/474))
- remove `StaticScripts`  resource ([#473](https://github.com/makspll/bevy_mod_scripting/pull/473))
- modify `ContextLoadFn` & `ContextReloadFn` & `HandlerFn` to use `WorldId` instead of direct config ([#472](https://github.com/makspll/bevy_mod_scripting/pull/472))
- remove `RuntimeContainer` & `RuntimeSettings`, add plugin runtime to static world local settings ([#471](https://github.com/makspll/bevy_mod_scripting/pull/471))
- add world-local static plugin config, remove `ContextLoadingSettings` resource ([#470](https://github.com/makspll/bevy_mod_scripting/pull/470))
- [**breaking**] refactor dependencies, point at bevy subcrates directly ([#463](https://github.com/makspll/bevy_mod_scripting/pull/463))
- restructure monorepo, rename `bevy_api_gen` to `bevy_mod_scripting_codegen` ([#461](https://github.com/makspll/bevy_mod_scripting/pull/461))
- inline `CallbackBuilder<P>` into `IntoScriptPluginParams` at compile time ([#456](https://github.com/makspll/bevy_mod_scripting/pull/456))
- inline `CallbackSettings<P>` into `IntoScriptPluginParam` at compile time ([#455](https://github.com/makspll/bevy_mod_scripting/pull/455))

## [0.15.1](https://github.com/makspll/bevy_mod_scripting/compare/v0.15.0...v0.15.1) - 2025-08-18

### Changed

- Remove asset_path field from ScriptAsset. ([#450](https://github.com/makspll/bevy_mod_scripting/pull/450))

### Fixed

- "luau" extension regression ([#453](https://github.com/makspll/bevy_mod_scripting/pull/453))

## [0.15.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.14.0...v0.15.0) - 2025-08-14

### Added

- [**breaking**] Use the Handles, Luke! ([#427](https://github.com/makspll/bevy_mod_scripting/pull/427)) ([#444](https://github.com/makspll/bevy_mod_scripting/pull/444))
# Changelog

## [0.13.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.12.0...v0.13.0) - 2025-07-05

### Added

- Include Entity in `ScriptCallbackResponseEvent` ([#425](https://github.com/makspll/bevy_mod_scripting/pull/425))
- Add on_script_reloaded callback. ([#421](https://github.com/makspll/bevy_mod_scripting/pull/421))
- Warn on unknown language. ([#418](https://github.com/makspll/bevy_mod_scripting/pull/418))

### Other

- Update 0.12.0.md
- Update 0.12.0.md
- Update CHANGELOG.md
- Update 0.12.0.md
- Create 0.12.0.md

## [0.12.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.11.1...v0.12.0) - 2025-04-07

### Added

- improve errors when entity is unavailable ([#410](https://github.com/makspll/bevy_mod_scripting/pull/410))
- [**breaking**] Add `BMSPlugin` group, feature flag for bindings per bevy crate & add script global filter options ([#408](https://github.com/makspll/bevy_mod_scripting/pull/408))
    - The CoreScriptGlobalsPlugin now also stores options for filtering registered globals, which can be changed.
- add option to emit response event on each callback  & `RunScriptCallback` command for "once-off" callbacks ([#403](https://github.com/makspll/bevy_mod_scripting/pull/403))
### Fixed

- `lua54` feature being forced ([#413](https://github.com/makspll/bevy_mod_scripting/pull/413))
- `GetTypeDependency` derive macro using the wrong path for `bms_core` ([#409](https://github.com/makspll/bevy_mod_scripting/pull/409))

### Other

- add script loading benchmark ([#411](https://github.com/makspll/bevy_mod_scripting/pull/411))
- refactor `ReflectReference` internally ([#406](https://github.com/makspll/bevy_mod_scripting/pull/406))
- reduces size of `ScriptValue` to 64 bytes, moves some dynamic function methods into function info ([#404](https://github.com/makspll/bevy_mod_scripting/pull/404))

## [0.11.1](https://github.com/makspll/bevy_mod_scripting/compare/v0.11.0...v0.11.1) - 2025-03-29

### Added

- bump bevy to 0.15.3 ([#401](https://github.com/makspll/bevy_mod_scripting/pull/401))

## [0.11.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.10.0...v0.11.0) - 2025-03-29

### Added

- allow the conversion of lua functions into `ScriptValue` via `DynamicScriptFunction` ([#396](https://github.com/makspll/bevy_mod_scripting/pull/396))
- improve tracing spans, add more benchmarks ([#394](https://github.com/makspll/bevy_mod_scripting/pull/394))
- add `profile_with_tracy` feature which plays nicely with bevy's `bevy/trace_tracy` feature ([#393](https://github.com/makspll/bevy_mod_scripting/pull/393))
- Add initial benchmarks, integrate them into CI & add getters/settters for `Scripts` resource ([#381](https://github.com/makspll/bevy_mod_scripting/pull/381))
- :sparkles: Dynamic Script Components, `register_new_component` binding, `remove_component` no longer requires `ReflectComponent` data ([#379](https://github.com/makspll/bevy_mod_scripting/pull/379))
- [**breaking**] optimize `get` and `set` functions, add `MagicFunctions` sub-registry ([#397](https://github.com/makspll/bevy_mod_scripting/pull/397))
- optimize access map ([#395](https://github.com/makspll/bevy_mod_scripting/pull/395))
- add ScriptValue override for printing opaque values ([#380](https://github.com/makspll/bevy_mod_scripting/pull/380))
- overhaul mdbook preprocessor, prettify generated docs, support dummy globals ([#377](https://github.com/makspll/bevy_mod_scripting/pull/377))

### Fixed

- fix global type cache not containing generic types ([#388](https://github.com/makspll/bevy_mod_scripting/pull/388))

### Other

- switch to hashbrown hashmap in the function registry ([#399](https://github.com/makspll/bevy_mod_scripting/pull/399))
- try play with hashing for access maps ([#398](https://github.com/makspll/bevy_mod_scripting/pull/398))
- allow check creation for bencher

## [0.10.0](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.11...v0.10.0) - 2025-03-16

### Added

- add global `types` cache making `get_type_by_name` redundant ([#370](https://github.com/makspll/bevy_mod_scripting/pull/370))
- :sparkles: Parallelizable Script Systems with `Res` and `Query` parameters & Schedule debugging utilities ([#361](https://github.com/makspll/bevy_mod_scripting/pull/361))
- Add missing `luau` extension, improve extension configuration options ([#366](https://github.com/makspll/bevy_mod_scripting/pull/366))
- *(ladfile)* improve globals in LAD format ([#372](https://github.com/makspll/bevy_mod_scripting/pull/372))
- [**breaking**] re-design `GetTypeDependencies` trait & add `GetTypeDependencies` derive macro ([#369](https://github.com/makspll/bevy_mod_scripting/pull/369))
- shorten import paths ([#367](https://github.com/makspll/bevy_mod_scripting/pull/367))
- allow lua scripts to insert `ScriptComponent`'s ([#359](https://github.com/makspll/bevy_mod_scripting/pull/359))

### Fixed

- [**breaking**] script contexts being completely overwritten on a re-load ([#345](https://github.com/makspll/bevy_mod_scripting/pull/345))
- unit enum variants other than `Option::None` being converted into `ScriptValue::Unit` ([#360](https://github.com/makspll/bevy_mod_scripting/pull/360))

### Other

- [**breaking**] Merge `ScriptContexts<T>` into `Scripts<T>` + Remove `Sync` bound from Contexts ([#350](https://github.com/makspll/bevy_mod_scripting/pull/350))

## [0.9.11](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.10...v0.9.11) - 2025-03-03

### Fixed

- plugin registration order affecting which globals are exported ([#346](https://github.com/makspll/bevy_mod_scripting/pull/346))

## [0.9.10](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.9...v0.9.10) - 2025-03-03

### Added

- add `map_get` function for cloning and returning values on a map ([#343](https://github.com/makspll/bevy_mod_scripting/pull/343))
- *(bms,ladfile_builder)* introduce app global instance registry and export them in `ladfile_builder` ([#340](https://github.com/makspll/bevy_mod_scripting/pull/340))

## [0.9.9](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.8...v0.9.9) - 2025-02-28

### Added

- Add `GlobalNamespace::system_builder`, `World::add_system` and allow dynamic system creation (#335)
- add `WithWorldGuard` and `HandlerContext` system parameters (#327)
- add test for construct using unit struct (#328)
- support setting hashmaps via reflection (#330)
- allow hashmap `FromScript` from list of tuples (#332)

## [0.9.8](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.7...v0.9.8) - 2025-02-25

### Added

- Allow trailing comma in callback_labels. (#325)

### Fixed

- `enable_context_sharing` not returning the plugin like a real builder

## [0.9.7](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.6...v0.9.7) - 2025-02-23

### Added

- create `ScriptingDocgenPlugin` to allow exporting `LAD` files + export BMS bindings (#303)
- add global functions to mdbook, allow documenting arguments and return values (#296)
- separate `ladfile` into `ladfile_builder` and `ladfile` crates (#293)
- add `construct` global for constructing arbitrary types & `Union` type (#302)
- pre-register reflected components with the world at finalize (#314)
- add allocator diagnostics (#305)
- improve warning on missing asset (#295)

### Fixed

- functions not releasing accesses correctly on error (#315)
- remove `reflect_functions` and `file_watcher` flags from bevy dependency (#316)

## [0.9.6](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.5...v0.9.6) - 2025-02-15

### Added

- create mdbook backend for LAD files (#287)

### Fixed

- compilation error with `bevy/trace_tracy` (#289)

## [0.9.5](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.4...v0.9.5) - 2025-02-12

### Added

- update bevy to 0.15.2 (#280)

## [0.9.4](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.3...v0.9.4) - 2025-02-12

### Added

- create `Language Agnostic Declaration` file format and `ladfile` crate (#274)
- Add `script_bindings` impl block derive macro (#263)
- add `TypedThrough` abstraction to function meta, and refactor (#272)
- refactor generated bindings to use new derive macro (#268)
- refactor core bindings to use new derive macro (#267)

### Fixed

- fix tracy compile errors and add tracy buid to CI (#277)
- don't use `new_unregistered` for most of core bindings macros (#270)

## [0.9.3](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.2...v0.9.3) - 2025-02-08

### Added

- add static scripts which do not need to be attached to entities to be run (#253)
- add recipient for specific language (#250)

## [0.9.2](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.1...v0.9.2) - 2025-02-08

### Added

- make `extractors` module non-public (#251)

### Fixed

- add missing extensions in the asset loader (#254)

## [0.9.1](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0...v0.9.1) - 2025-02-01

### Fixed

- bump `bevy` to 0.15.1 (#241)

## [0.9.0-alpha.9](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0-alpha.8...v0.9.0-alpha.9) - 2025-01-28

### Fixed

- prevent allocation and component ID ranges from overlapping (#230)

## [0.9.0-alpha.8](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0-alpha.7...v0.9.0-alpha.8) - 2025-01-27

### Added

- re-implement rhai again (#222)
- add `ScriptValue::Map` and create appropriate conversions in lua and rhai (#229)
- Add `functions` script method, and create function info scaffolding (#228)
- Call custom `get` and `set` functions on the type when indexing. (#226)
- Add `optional` arguments to script functions (#225)
- Add world.with_or_insert_component_mut() (#223)

## [0.9.0-alpha.7](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0-alpha.6...v0.9.0-alpha.7) - 2025-01-20

### Added

- [**breaking**] Remove `WorldCallbackAccess` & Combine context args for dynamic functions into one `FunctionCallContext` (#219)
- Add component `upsert` function (#218)

## [0.9.0-alpha.6](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0-alpha.5...v0.9.0-alpha.6) - 2025-01-19

### Added

- Don't panic! (#216)

## [0.9.0-alpha.5](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0-alpha.4...v0.9.0-alpha.5) - 2025-01-19

### Fixed

- Fix missing functions in codegen (#210)

## [0.9.0-alpha.3](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0-alpha.2...v0.9.0-alpha.3) - 2025-01-14

### Added

- Improvements to BMS in multi-language context (#194)
- Implement global namespace registration (#202)
- make script contexts public (#193)

## [0.9.0-alpha.2](https://github.com/makspll/bevy_mod_scripting/compare/v0.9.0-alpha.1...v0.9.0-alpha.2) - 2025-01-05

### Added

- Dynamic function registry and dynamic function calls
- `bevy_mod_scripting_functions` crate added, containing built-in dynamic functions callable from scripts
- Lua dynamic function call mechanism
- Dynamic functions automatically register their argument and return types with the type registry
- Added set of `IntoScript`, `FromScript`, `IntoScriptRef`, and `FromScriptRef` traits 
- Added `ScriptAllocator` to manage lifetimes of non-world stored types (such as `Vec2` created via scripts etc..)
- Added `AccessMap` dynamic safety mechanism, every access is now small, and does not require mutexing the entire world

### Changed
- Complete plugin re-write, expect breakages everywhere
- `prelude` imports removed
- `ScriptValue` abstraction replacing the concept of a generic event argument type. Each event payload is a `ScriptValue`
- `world` is now a static reference, `world:function` calls must be replaced with `world.function` calls
- Documentation generation was temporarilly removed
- `Teal` and `Tealr` was removed
- `bevy_mod_scripting_derive`, `bevy_mod_scripting_common` and other derive crates as well as `bevy_event_priority` and `bevy_script_api` crates were removed
- Temporarilly suspended full rhai and rune support until next non-alpha release
- Removed Deferred reflection mechanism
- Added `mdbook` documentation book
- Removed `APIProvider` traits in favour of various configuration resources
- Specific registration of `Vec<T>` and `Option<T>` via `register_lua_vec` etc.. is no longer necessary, reflection *just* works on all registered types
- Expanded core library of `ReflectReference` functions
- Removed `LuaProxyable` abstraction and all custom type data, everything is now driven via normal reflection
- All references are now represented via either references to the world or to a `ScriptAllocator`
- Accessing anything in the world requires claiming the appropriate `AccessMap` locks to do so safely (which is abstracted away with various utility functions)
- And much more

## [0.8.0-alpha.2](https://github.com/makspll/bevy_mod_scripting/compare/v0.8.0-alpha.1...v0.8.0-alpha.2) - 2024-12-03

### Fixed

- bug when compiling without `teal` feature ([#148](https://github.com/makspll/bevy_mod_scripting/pull/148))

### Other

- Small fixes ([#155](https://github.com/makspll/bevy_mod_scripting/pull/155))
- Luau support attempt ([#154](https://github.com/makspll/bevy_mod_scripting/pull/154))
- Bump bevy & bevy console ([#153](https://github.com/makspll/bevy_mod_scripting/pull/153))
- Fix failing doctest ([#146](https://github.com/makspll/bevy_mod_scripting/pull/146))
- update Cargo.toml dependencies

## [0.8.0-alpha.1](https://github.com/makspll/bevy_mod_scripting/compare/v0.8.0-alpha.0...v0.8.0-alpha.1) - 2024-11-10

### Other

- Bump Bevy release candidate ([#143](https://github.com/makspll/bevy_mod_scripting/pull/143))
- update Cargo.toml dependencies

## [0.7.1](https://github.com/makspll/bevy_mod_scripting/compare/bevy_mod_scripting-v0.7.0...bevy_mod_scripting-v0.7.1) - 2024-11-03

### Other

- Documentation generation hotfixes ([#130](https://github.com/makspll/bevy_mod_scripting/pull/130))

## [0.7.0](https://github.com/makspll/bevy_mod_scripting/compare/bevy_mod_scripting-v0.6.0...bevy_mod_scripting-v0.7.0) - 2024-11-03

### Other

- Add dynamic query examples ([#120](https://github.com/makspll/bevy_mod_scripting/pull/120))
- Migrate to bevy 0.14 ([#127](https://github.com/makspll/bevy_mod_scripting/pull/127))
- Fix Broken Example ([#123](https://github.com/makspll/bevy_mod_scripting/pull/123))
- Fix cross-platform CI.yml ([#111](https://github.com/makspll/bevy_mod_scripting/pull/111))
- update metadata

## v0.2.2
- Bump `tealr_doc_gen` and `tealr` versions
- Change bevy dependency semver to "0.9"
## v0.2.1
### Added
- Automatic documentation publishing for lua Bevy api 
- Added binary for generating documentation
### Fixed
- Fixed bug where errors in documenation generation didn't propagate properly
- Fixed broken link in readme.md

## v0.2.0
### Added
- Added support for the Bevy API for Rhai
- Foundations laid for proxy macro for Rhai
- Added `game_of_life` and `bevy_api` examples for Rhai
- Added more hooks for APIProviders. `entity` and `world` constants are now set by API providers and hence you must register the `BevyAPIProvider` for your scripting language to access those. This let's us accomodate people who want barebones scripting without access to Bevy, or roll their own fully fledged API's.
### Changed
- Revived `console_integration` examples
- Major changes to low level API's
- Major import structure changes
- Split crate into smaller crates
- Added more control over what's pulled into the dependency tree with finely grained features

## v0.1.1
### Added 
- Added `CHANGELOG.md`
- Incorporated `cargo release`
### Changed
- Fixed broken example links in `readme.md`

## v0.1.0
Initial version
