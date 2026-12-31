-- NodeIndex
local NodeIndex = import_namespace("animation").NodeIndex
local node = NodeIndex.new(3)
assert(node:index() == 3, "index returns the number it was made from")
assert(NodeIndex.new(0):index() == 0, "index zero")

-- clips are assets
local AnimationClip = import_namespace("animation").AnimationClip
local clip = AnimationClip.load("model.glb#Animation0")
local path = import_namespace("bms.world").asset_path(clip)
assert(path == "model.glb#Animation0", "asset path of the clip")
