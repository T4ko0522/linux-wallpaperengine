from contextlib import ExitStack
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import time
import unittest
from xml.sax.saxutils import escape


BINARY = os.environ.get("WALLPAPERENGINE_SHADER_TIMELINE_TEST_BINARY")
ASSETS = Path(__file__).resolve().parent / "fixtures" / "authored-size"
FONT_FIXTURE = ASSETS.parent / "parented-text" / "materials" / "fonts" / "fixture.ttf"
BACKGROUND = (51, 102, 204)
STATIC = (25, 25, 25)
ANIMATED = (229, 25, 229)
RECTANGLE = (224, 80, 32)
DEPTH_RECTANGLE = (32, 184, 160)


def write_json(path, value):
    path.write_text(json.dumps(value))


def track(value, **options):
    return {"value": value, "animation": {
        "options": {"fps": 30, "length": 30, "mode": "single", **options},
    }}


def animated_value(**options):
    setting = track(0.1, **options)
    setting["animation"]["c0"] = [{"frame": 0, "value": 0.1}, {"frame": 30, "value": 0.9}]
    return setting


def make_varying_width_scene(project, *, inactive_declaration):
    shutil.copytree(ASSETS, project)
    declaration = "varying vec4 v_TexCoord;"
    assignment = "v_TexCoord.xy = a_TexCoord;\n    v_TexCoord.zw = vec2(0.75, 0.25);"
    if inactive_declaration:
        declaration = """#if 0
varying vec4 v_TexCoord;
#else
out vec2 v_TexCoord;
#endif"""
        assignment = "v_TexCoord = a_TexCoord;"
    (project / "shaders/rectangle.vert").write_text(f"""
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
uniform mat4 g_ModelViewProjectionMatrix;
{declaration}

void main() {{
    gl_Position = g_ModelViewProjectionMatrix * vec4(a_Position, 1.0);
    {assignment}
}}
""")
    (project / "shaders/rectangle.frag").write_text("""
varying vec2 v_TexCoord;

void main() {
    vec2 uv = v_TexCoord;
    gl_FragColor = uv.x < 0.5 ? vec4(1.0, 0.0, 0.0, 1.0) : vec4(0.0, 1.0, 0.0, 1.0);
}
""")


def make_uniform_type_scene(project):
    shutil.copytree(ASSETS, project)
    vertex = project / "shaders/rectangle.vert"
    vertex.write_text(vertex.read_text() + """
#if 0
uniform vec2 g_Tint; // {"material":"tint","default":"1 0"}
uniform vec2 g_Accent; // {"material":"accent","default":"1 0"}
#endif
""")
    (project / "shaders/rectangle.frag").write_text("""
uniform vec4 g_Tint; // {"material":"tint","default":"1 0 0 1"}
uniform vec4 g_Accent; // {"material":"accent","default":"0 0 1 0"}
void main() {
    gl_FragColor = g_Tint + g_Accent;
}
""")
    material = project / "materials/rectangle.json"
    data = json.loads(material.read_text())
    data["passes"][0]["constantshadervalues"] = {"tint": "0 1 0 1"}
    write_json(material, data)


def make_script_properties_scene(project):
    shutil.copytree(ASSETS, project)
    metadata = json.loads((project / "project.json").read_text())
    metadata.setdefault("general", {})["properties"] = {
        "showformat": {"type": "bool", "value": False},
    }
    write_json(project / "project.json", metadata)

    scene = json.loads((project / "scene.json").read_text())
    label = scene["objects"][0]
    label.update(origin="45 48 0", size="22 22")
    vector_cue = dict(label, id=2, name="Numeric property cue", origin="115 48 0", visible=False)
    label["visible"] = {
        "value": False,
        "scriptproperties": {
            "format": {"value": "{day}, {month} {date}"},
            "duration": "12 hours",
            "vector": "115 48 0",
        },
        "script": """
export var scriptProperties = createScriptProperties()
    .addText({name: 'format', value: ''})
    .addText({name: 'duration', value: ''})
    .finish();

let showLabel = false;
export function applyUserProperties(p) {
    if (typeof p.showformat !== 'boolean') return;
    const format = scriptProperties.format;
    const duration = scriptProperties.duration;
    showLabel = p.showformat
        && typeof format === 'string' && format === '{day}, {month} {date}'
        && typeof duration === 'string' && duration === '12 hours';
    const vector = scriptProperties.vector;
    thisScene.getLayer('Numeric property cue').visible = p.showformat
        && typeof vector === 'object' && vector !== null
        && vector.x === 115 && vector.y === 48 && vector.z === 0;
}
export function update() { return showLabel; }
""",
    }
    scene["objects"].append(vector_cue)
    write_json(project / "scene.json", scene)


def make_script_order_scene(project):
    shutil.copytree(ASSETS, project)
    metadata = json.loads((project / "project.json").read_text())
    metadata.setdefault("general", {})["properties"] = {
        "go": {"type": "bool", "value": False},
    }
    write_json(project / "project.json", metadata)

    scene = json.loads((project / "scene.json").read_text())
    base = scene["objects"][0]
    first = dict(base, id=200, name="Hidden first", origin="45 48 0", size="22 22")
    last = dict(base, id=2, name="Ordered cue", origin="115 48 0", size="22 22")
    visibility = track(False, name="hidden-clock", startpaused=True, length=15,
                       events=[{"frame": 0, "name": "started"}])
    visibility["script"] = """
export function applyUserProperties(p) {
    if (typeof p.go !== 'boolean') return;
    shared.propertyTime = engine.runtime;
    shared.propertyValue = p.go;
    if (p.go) thisLayer.getAnimation('hidden-clock').play();
}
export function animationEvent(event) {
    if (event.frame === 0 && event.name === 'started') shared.eventTime = engine.runtime;
}
export function update() {
    shared.updateTime = engine.runtime;
    return false;
}
"""
    first["visible"] = visibility
    last["visible"] = {"value": False, "script": """
let enabled = false;
let eventWasSameFrame = false;
export function applyUserProperties(p) {
    if (typeof p.go !== 'boolean') return;
    enabled = p.go && shared.propertyTime === engine.runtime && shared.propertyValue === p.go;
}
export function update() {
    if (shared.eventTime === engine.runtime) eventWasSameFrame = true;
    return enabled && eventWasSameFrame && shared.updateTime === engine.runtime;
}
"""}
    # Layer IDs deliberately disagree with authored order, with unscripted
    # layers between the two scripts.
    unscripted = [dict(base, id=300 + i, name=f"Unscripted {i}", visible=False)
                  for i in range(16)]
    scene["objects"] = [first, *unscripted, last]
    write_json(project / "scene.json", scene)


def make_markerless_puppet_scene(project):
    shutil.copytree(ASSETS.parent / "puppet-effects", project)
    mdl_path = project / "models/card.mdl"
    mdl = mdl_path.read_bytes()
    static_key = struct.pack("<9f", 40, 0, 0, 0, 0, 0, 1, 1, 1)
    initial_key = struct.pack("<9f", 0, 0, 0, 0, 0, 0, 1, 1, 1)
    assert mdl.count(static_key * 2) == 1
    mdl_path.write_bytes(mdl.replace(static_key * 2, initial_key + static_key, 1))

    metadata = json.loads((project / "project.json").read_text())
    metadata.setdefault("general", {})["properties"] = {
        "rate": {"type": "slider", "value": 0, "min": 0, "max": 1},
    }
    write_json(project / "project.json", metadata)

    scene = json.loads((project / "scene.json").read_text())
    image = scene["objects"][0]
    image["animationlayers"] = [{
        "id": 1, "animation": 7, "blend": 1, "visible": True,
        "rate": {"value": 0, "user": "rate"},
    }]
    image["effects"] = []
    image["visible"] = {"value": True, "script": "export function update() { return true; }"}
    scene["objects"] = [image]
    write_json(project / "scene.json", scene)


def make_effect_visibility_scene(project, mode):
    shutil.copytree(ASSETS, project)
    metadata = json.loads((project / "project.json").read_text())
    metadata.setdefault("general", {})["properties"] = {
        "run_effect": {"type": "bool", "value": False},
    }
    write_json(project / "project.json", metadata)

    script = """
let enabled = false;
export function applyUserProperties(p) {
    if (typeof p.run_effect === 'boolean') enabled = p.run_effect;
}
export function update(value) {
    return typeof value === 'boolean' && enabled;
}
"""
    if mode == "this-object":
        script = """
export function applyUserProperties(p) {
    if (typeof p.run_effect !== 'boolean') return;
    const enabled = p.run_effect;
    engine.setTimeout(() => {
        if (thisObject.visible === !enabled) thisObject.visible = enabled;
    }, 0);
}
"""

    scene = json.loads((project / "scene.json").read_text())
    image = scene["objects"][0]
    visibility = {"value": False, "script": script}
    if mode == "timeline":
        visibility = track(False, name="effect-clock", startpaused=True, length=15,
                           events=[{"frame": 0, "name": "opened"}])
        visibility["script"] = """
const clock = thisLayer.getAnimation('effect-clock');
let opened = 0;
export function applyUserProperties(p) {
    if (p.run_effect === true) clock.play();
}
export function animationEvent(event) {
    if (event.frame === 0 && event.name === 'opened') thisObject.visible = ++opened === 1;
}
"""
    if mode in ("owner-event", "hidden-owner-event"):
        visibility = track(mode == "owner-event", name="effect-clock",
                           events=[{"frame": 24, "name": "opened"}])
        image["origin"] = {"value": "80 48 0", "script": """
export function animationEvent(event) {
    if (event.frame === 24 && event.name === 'opened') thisLayer.origin = {x: 115, y: 48, z: 0};
}
"""}
    if mode in ("paused-keys", "script-overrides-keys"):
        visibility = track(False, name="effect-clock", startpaused=True, fps=10, length=20)
        visible_keys = [(0, 0), (4, 0), (8, 1), (14, 1), (18, 0), (20, 0)]
        image["origin"] = {"value": "80 48 0", "script": """
const clock = thisLayer.getAnimation('effect-clock');
export function applyUserProperties(p) {
    if (p.run_effect === true) clock.play();
}
"""}
        if mode == "script-overrides-keys":
            visible_keys = [(0, 0), (4, 0), (8, 1), (20, 1)]
            visibility["animation"]["options"]["events"] = [{"frame": 12, "name": "plateau"}]
            visibility["script"] = """
export function applyUserProperties(p) {
    if (p.run_effect === true && thisObject.visible === false) {
        thisObject.visible = false;
        shared.wroteEffectVisibility = true;
    }
}
"""
            cue = dict(image, id=2, name="Visibility override cue", origin="130 48 0",
                       size="16 16", visible=False)
            scene["objects"].append(cue)
            image["origin"]["script"] += """
export function animationEvent(event) {
    if (event.name === 'plateau' && shared.wroteEffectVisibility === true) {
        thisScene.getLayer('Visibility override cue').visible = true;
    }
}
"""
        visibility["animation"]["c0"] = [
            {"frame": frame, "value": value} for frame, value in visible_keys
        ]
    if mode in ("automatic-keys", "keys-with-invalid-event"):
        visibility = track(False, fps=10, length=25)
        if mode == "keys-with-invalid-event":
            visibility["animation"]["options"]["events"] = [{"frame": 26, "name": "outside"}]
        # A nonzero sample below the boolean threshold still leaves the effect hidden.
        visible_keys = [(0, 0.25), (12, 0.25), (16, 0.5), (25, 0.5)]
        visibility["animation"]["c0"] = [
            {"frame": frame, "value": value} for frame, value in visible_keys
        ]
    image["effects"] = [{
        "file": "effects/swap-colors.json",
        "visible": visibility,
    }]
    write_json(project / "scene.json", scene)
    (project / "effects").mkdir()
    write_json(project / "effects/swap-colors.json", {
        "passes": [{"material": "materials/swap-colors.json"}],
    })
    write_json(project / "materials/swap-colors.json", {
        "passes": [{"shader": "missing-shader" if mode == "hidden-owner-event" else "swap-colors"}],
    })
    shutil.copyfile(project / "shaders/rectangle.vert", project / "shaders/swap-colors.vert")
    (project / "shaders/swap-colors.frag").write_text("""
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() { gl_FragColor = texSample2D(g_Texture0, v_TexCoord).bgra; }
""")


def make_font_comparison_scene(project, *, comparison_text, comparison_font):
    shutil.copytree(ASSETS, project)
    embedded = project / "materials" / "fonts" / FONT_FIXTURE.name
    embedded.parent.mkdir()
    shutil.copyfile(FONT_FIXTURE, embedded)

    scene = json.loads((project / "scene.json").read_text())
    glyph = {
        "id": 1, "name": "Embedded glyph", "text": "F", "origin": "45 48 0",
        "pointsize": 3.84375, "font": "materials/fonts/fixture.ttf",
    }
    scene["objects"] = [
        glyph,
        dict(glyph, id=2, name="Comparison glyph", origin="115 48 0",
             text=comparison_text, font=comparison_font),
    ]
    write_json(project / "scene.json", scene)


def make_system_font_scene(project, root):
    make_font_comparison_scene(project, comparison_text="F", comparison_font="systemfont_arial")
    font = root / "fonts" / FONT_FIXTURE.name
    font.parent.mkdir()
    shutil.copyfile(FONT_FIXTURE, font)

    config = root / "fonts.conf"
    config.write_text(f"""<?xml version="1.0"?>
<fontconfig>
    <dir>{escape(str(font.parent))}</dir>
    <cachedir>{escape(str(root / "font-cache"))}</cachedir>
    <alias><family>Arial</family><prefer><family>Rewrite Fixture</family></prefer></alias>
</fontconfig>
""")

    return config, font


def make_fractional_text_scene(project):
    make_font_comparison_scene(project, comparison_text="F", comparison_font="materials/fonts/fixture.ttf")
    path = project / "scene.json"
    scene = json.loads(path.read_text())
    scene["objects"][1].update(origin="0 0 0", parent=3)
    scene["objects"].insert(1, {
        "id": 3, "name": "Half-scale text parent", "solid": True,
        "origin": "115 48 0", "scale": "0.5 0.5 1",
    })
    write_json(path, scene)


def make_camera_scene(project, mode):
    shutil.copytree(ASSETS, project)
    metadata = json.loads((project / "project.json").read_text())
    properties = {
        "go": {"type": "slider", "value": 0, "min": 0, "max": 1},
    }
    if mode == "general-zoom":
        properties["zoomlevel"] = {"type": "slider", "value": 1, "min": 0.5, "max": 1.5}
    if mode == "pan":
        properties["layerzoom"] = {"type": "slider", "value": 1, "min": 1, "max": 2}
    if mode != "zoom":
        enabled = not mode.startswith("path") and mode != "scripted-transforms"
        properties["cameraenabled"] = {"type": "bool", "value": enabled}
    metadata.setdefault("general", {})["properties"] = properties
    write_json(project / "project.json", metadata)

    scene = json.loads((project / "scene.json").read_text())
    if mode == "scripted-transforms":
        rectangle = scene["objects"][0]
        rectangle["size"] = "24 16"
        cue = dict(rectangle, id=2, name="Camera getter cue", origin="120 48 0",
                   size="12 12", visible=False)
        rectangle["visible"] = {"value": True, "script": """
let original;

function isVector(v, x, y, z) {
    return v && v.x === x && v.y === y && v.z === z;
}

function isCamera(value, x, zoom = 1) {
    return isVector(value.eye, x, 0, 1) && isVector(value.center, x, 0, 0)
        && isVector(value.up, 0, 1, 0) && value.zoom === zoom;
}

function eyeAndCenterAtX(value, x) {
    return {
        eye: {x, y: value.eye.y, z: value.eye.z},
        center: {x, y: value.center.y, z: value.center.z}
    };
}

export function applyUserProperties(p) {
    const cue = thisScene.getLayer('Camera getter cue');
    if (p.cameraenabled === true) {
        const current = thisScene.getCameraTransforms();
        if (!isCamera(current, 0)) return;
        original = current;
        thisScene.setCameraTransforms(eyeAndCenterAtX(current, current.eye.x + 24));
        const updated = thisScene.getCameraTransforms();
        if (!isCamera(updated, 24)) return;
        updated.eye.x = -99;
        if (updated.eye.x !== -99 || !isCamera(thisScene.getCameraTransforms(), 24)) return;
        try {
            thisScene.setCameraTransforms({...eyeAndCenterAtX(current, 48), zoom: 1e30});
        } catch (error) {
            // The invalid update must leave the whole camera transform intact.
        }
        cue.visible = isCamera(thisScene.getCameraTransforms(), 24);
    } else if (p.cameraenabled === false && original) {
        thisScene.setCameraTransforms({eye: original.eye, center: original.center, zoom: original.zoom});
        cue.visible = !isCamera(thisScene.getCameraTransforms(), 0);
    } else if (p.go === 1 && original) {
        thisScene.setCameraTransforms({zoom: 0.5});
        cue.visible = isCamera(thisScene.getCameraTransforms(), 24, 0.5);
    }
}
"""}
        scene["objects"].append(cue)
        write_json(project / "scene.json", scene)
        return

    zoom = track(1, name="zoom", startpaused=True, length=15)
    zoom["animation"]["c0"] = [{"frame": 0, "value": 1}, {"frame": 15, "value": 2}]
    clock = {"pan": "pan", "rotation": "roll"}.get(mode, "zoom")
    camera = {
        "id": 2,
        "name": "Camera",
        "camera": "default",
        "origin": "0 0 0",
        "zoom": zoom,
        "visible": {"value": True, "script": f"""
export function applyUserProperties(p) {{
    if (p.go === 1) thisLayer.getAnimation('{clock}').play();
}}
"""},
    }
    if mode == "general-zoom":
        scene["general"]["zoom"] = {"value": 1, "user": "zoomlevel"}
        scene["objects"][0]["size"] = "40 24"
    if mode == "pan":
        scene["objects"][0]["size"] = "24 16"
        origin = track("0 0 0", name="pan", startpaused=True, length=15)
        origin["animation"]["c0"] = [{"frame": 0, "value": 0}, {"frame": 15, "value": 24}]
        origin["animation"]["c1"] = [{"frame": 0, "value": 0}, {"frame": 15, "value": 12}]
        camera["origin"] = origin
        camera["zoom"] = {"value": 1, "user": "layerzoom"}
    if mode == "rotation":
        scene["objects"][0].update(origin="108 48 0", size="24 10")
        roll = track("0 0 0", name="roll", startpaused=True, length=15)
        roll["animation"]["c2"] = [
            {"frame": 0, "value": 0}, {"frame": 15, "value": math.pi / 2},
        ]
        camera["angles"] = roll
        camera["zoom"] = 1
    if mode == "path":
        scene["objects"][0]["size"] = "32 20"
        camera.update(path="camera-path.json", zoom=1, visible={"value": False})
        samples = [(0, 0.75, 0), (7, 0.75, 0), (10, 1.25, 12),
                   (15, 1.25, 12), (18, 2, 20), (20, 2, 20)]
        horizontal_path = [{"frame": frame, "value": x} for frame, _, x in samples]
        write_json(project / camera["path"], {"paths": [{
            "options": {"fps": 10, "length": 20, "mode": "single"},
            "zoom": [{"frame": frame, "value": zoom} for frame, zoom, _ in samples],
            "eye": {"c0": horizontal_path},
            "center": {"c0": horizontal_path, "c2": [{"frame": 0, "value": -5}]},
        }]})
    if mode in ("path-tilt", "path-depth", "path-parent-depth"):
        camera.update(path="camera-path.json", zoom=1, visible={"value": False})
        write_json(project / camera["path"], {"paths": [{
            "options": {"fps": 10, "length": 20, "mode": "single"},
            # Keep the entire tilted card in front of the near plane.
            "eye": {"c0": [{"frame": 0, "value": -40 * math.sqrt(3)}],
                    "c1": [{"frame": 0, "value": 0}], "c2": [{"frame": 0, "value": 40}]},
            "center": {"c0": [{"frame": 0, "value": 0}],
                       "c1": [{"frame": 0, "value": 0}], "c2": [{"frame": 0, "value": 0}]},
            "up": {"c0": [{"frame": 0, "value": 0}], "c1": [{"frame": 0, "value": 1}],
                   "c2": [{"frame": 0, "value": 0}]},
            "zoom": [{"frame": 0, "value": 1}],
        }]})
    if mode in ("path-depth", "path-parent-depth"):
        rectangle = scene["objects"][0]
        rectangle["size"] = "24 16"
        depth_rectangle = dict(rectangle, id=3, name="Depth rectangle", origin="80 48 -24",
                               image="models/depth.json")
        if mode == "path-parent-depth":
            scene["objects"].append({"id": 4, "name": "Depth group", "solid": True, "origin": "0 0 -8"})
            depth_rectangle.update(origin="80 48 -16", parent=4)
        scene["objects"].append(depth_rectangle)
        model = json.loads((project / "models/rectangle.json").read_text())
        model["material"] = "materials/depth.json"
        write_json(project / "models/depth.json", model)
        write_json(project / "materials/depth.json", {
            "passes": [{"shader": "depth", "textures": ["rectangle"]}],
        })
        shutil.copyfile(project / "shaders/rectangle.vert", project / "shaders/depth.vert")
        (project / "shaders/depth.frag").write_text("""
void main() { gl_FragColor = vec4(32.0, 184.0, 160.0, 255.0) / 255.0; }
""")
    if mode != "zoom":
        camera["visible"]["user"] = "cameraenabled"
    scene["objects"].append(camera)
    write_json(project / "scene.json", scene)


def make_workshop_alpha_scene(project):
    shutil.copytree(ASSETS, project)
    metadata = json.loads((project / "project.json").read_text())
    metadata.setdefault("general", {})["properties"] = {
        "go": {"type": "slider", "value": 0, "min": 0, "max": 1},
    }
    write_json(project / "project.json", metadata)

    scene = json.loads((project / "scene.json").read_text())
    base = scene["objects"][0]
    animated = dict(base, id=297, origin="45 48 0", size="22 22")
    indicator = dict(base, id=2, name="cue", origin="115 48 0", size="22 22", visible=False)
    # Workshop 3212731906, object 297. The CLI property replaces the
    # source scene's cursorClick trigger in this isolated reproduction.
    alpha = track(0.73000002, name="LogoShake", startpaused=True, fps=30, length=120,
                  wraploop=None, events=[{"frame": 0, "name": "文本框"}])
    alpha["animation"]["c0"] = [
        {"frame": 0, "value": 0, "front": {"enabled": True, "x": 1, "y": 0}},
        {"frame": 30, "value": 0.55881947,
         "back": {"enabled": True, "x": -0.91666669, "y": -0.056945127},
         "front": {"enabled": True, "x": 1, "y": 0.047454271}},
        {"frame": 55, "value": 0.56945127,
         "back": {"enabled": True, "x": -1, "y": 0.031045526},
         "front": {"enabled": True, "x": 0.77777779, "y": -0.055881947}},
        {"frame": 100, "value": 0, "back": {"enabled": True, "x": -1, "y": 0}},
    ]
    animated["alpha"] = alpha
    animated["visible"] = {"value": False, "script": """
let started = false;
let cues = 0;
export function applyUserProperties(p) {
    if (p.go === 1) {
        started = true;
        thisLayer.getAnimation('LogoShake').play();
    }
}
export function animationEvent(event, value) {
    ++cues;
    thisScene.getLayer('cue').visible =
        started && cues === 1 && event.frame === 0 && event.name === '文本框' && value === false;
}
export function update() { return started; }
"""}
    scene["objects"] = [animated, indicator]
    write_json(project / "scene.json", scene)
    write_json(project / "materials/rectangle.json", {
        "passes": [{"shader": "rectangle", "textures": ["rectangle"], "blending": "translucent"}],
    })
    (project / "shaders/rectangle.frag").write_text("""
uniform sampler2D g_Texture0;
uniform float g_Alpha;
varying vec2 v_TexCoord;
void main() {
    gl_FragColor = texSample2D(g_Texture0, v_TexCoord);
    gl_FragColor.a *= g_Alpha;
}
""")


def make_scene(project, material_children):
    shutil.copytree(ASSETS, project)
    metadata = json.loads((project / "project.json").read_text())
    metadata.setdefault("general", {})["properties"] = {
        "go": {"type": "slider", "value": 0, "min": 0, "max": 1},
    }
    write_json(project / "project.json", metadata)

    scene = json.loads((project / "scene.json").read_text())
    left = dict(scene["objects"][0], origin="45 48 0", size="22 22")
    right = dict(left, id=2, origin="115 48 0")

    def add_effect(layer, constants):
        layer["effects"] = [{"file": "effects/tint.json", "passes": [
            {"id": 0, "constantshadervalues": constants},
        ]}]

    clock = track(0.5, name="paint", startpaused=True, children=[{"key": "tint"}])
    cue = animated_value(
        smoothing=None, parent={"key": "clock"}, events=[{"name": "painted", "frame": 15}],
    )
    add_effect(left, {"clock": clock} if material_children else {"clock": clock, "tint": cue})
    add_effect(right, {"clock": 0.25, "tint": animated_value(parent={"key": "clock"})})
    left["visible"] = {"value": False, "script": """
const paint = thisLayer.getAnimation('paint');
let cues = 0;
export function applyUserProperties(p) { if (p.go === 1) paint.play(); }
export function animationEvent(e) { if (e.name === 'painted') ++cues; }
export function update() { return cues === 1; }
"""}
    scene["objects"] = [left, right]
    write_json(project / "scene.json", scene)
    (project / "effects").mkdir()
    write_json(project / "effects/tint.json", {"passes": [{"material": "materials/tint.json"}]})
    passes = [
        {"shader": "tint", "constantshadervalues": {"still": animated_value(startpaused=True)}},
        {"shader": "mix"},
    ]
    if material_children:
        passes[0]["constantshadervalues"]["tint"] = cue
        passes[1]["constantshadervalues"] = {"tint": animated_value(parent={"key": "clock"})}
    write_json(project / "materials/tint.json", {"passes": passes})

    for shader in ("tint", "mix"):
        shutil.copyfile(project / "shaders/rectangle.vert", project / f"shaders/{shader}.vert")
    (project / "shaders/tint.frag").write_text("""
uniform vec3 g_Tint; // {"material":"tint","default":"0 0 0"}
uniform float g_Still; // {"material":"still","default":0.1}
void main() { gl_FragColor = vec4(g_Tint.r, g_Still, 0., 1.); }
""")
    (project / "shaders/mix.frag").write_text("""
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
uniform vec3 g_Tint; // {"material":"tint","default":"0 0 0"}
void main() {
    vec4 source = texSample2D(g_Texture0, v_TexCoord);
    gl_FragColor = vec4(source.r, source.g, g_Tint.r, 1.);
}
""")


@unittest.skipUnless(BINARY, "Set WALLPAPERENGINE_SHADER_TIMELINE_TEST_BINARY in a Wayland session")
class SceneShaderTimelineTest(unittest.TestCase):
    def test_property_starts_both_passes_and_delivers_one_event(self):
        self.check_scene(material_children=False)

    def test_material_children_resolve_the_shared_override_clock(self):
        self.check_scene(material_children=True)

    def test_workshop_alpha_timeline_delivers_its_frame_zero_event(self):
        self.check_scene(material_children=False, workshop_alpha=True)

    def test_property_starts_the_orthographic_camera_zoom(self):
        self.check_scene(material_children=False, camera="zoom")

    def test_property_changes_common_zoom_independently_of_the_camera(self):
        self.check_scene(material_children=False, camera="general-zoom")

    def test_property_starts_the_orthographic_camera_pan(self):
        self.check_scene(material_children=False, camera="pan")

    def test_property_starts_the_orthographic_camera_rotation(self):
        self.check_scene(material_children=False, camera="rotation")

    def test_selected_camera_plays_its_path_and_pauses_while_hidden(self):
        self.check_scene(material_children=False, camera="path")

    def test_selected_camera_path_tilt_foreshortens_only_the_horizontal_axis(self):
        self.check_scene(material_children=False, camera="path-tilt")

    def test_selected_camera_projects_authored_image_depth(self):
        self.check_scene(material_children=False, camera="path-depth")

    def test_selected_camera_projects_inherited_image_depth(self):
        self.check_scene(material_children=False, camera="path-parent-depth")

    def test_property_updates_static_camera_through_scene_script(self):
        self.check_scene(material_children=False, camera="scripted-transforms")

    def test_running_image_script_keeps_authored_property_strings(self):
        self.check_scene(material_children=False, script_properties=True)

    def test_hidden_scripts_keep_authored_order_after_timeline_events_and_property_updates(self):
        self.check_scene(material_children=False, script_order=True)

    def test_markerless_puppet_moves_and_holds_after_live_rate_change(self):
        self.check_scene(material_children=False, puppet_clock=True)

    def test_fragment_can_assign_a_narrower_varying_to_a_local_vector(self):
        self.check_scene(material_children=False, varying_width="mixed")

    def test_inactive_wider_declaration_keeps_the_active_varying_width(self):
        self.check_scene(material_children=False, varying_width="inactive")

    def test_defaults_and_material_constants_use_the_linked_uniform_type(self):
        self.check_scene(material_children=False, uniform_type=True)

    def test_running_image_effect_visibility_follows_scene_script(self):
        self.check_scene(material_children=False, effect_visibility="return-value")

    def test_running_image_effect_visibility_uses_this_object_in_a_timer(self):
        self.check_scene(material_children=False, effect_visibility="this-object")

    def test_running_image_effect_visibility_uses_its_frame_zero_event(self):
        self.check_scene(material_children=False, effect_visibility="timeline")

    def test_effect_visibility_timeline_notifies_the_owning_image(self):
        self.check_scene(material_children=False, effect_visibility="owner-event")

    def test_hidden_effect_event_does_not_prepare_an_inactive_shader(self):
        self.check_scene(material_children=False, effect_visibility="hidden-owner-event")

    def test_effect_visibility_keys_follow_the_parent_scripts_playback(self):
        self.check_scene(material_children=False, effect_visibility="paused-keys")

    def test_unnamed_effect_visibility_keys_activate_an_initially_hidden_effect(self):
        self.check_scene(material_children=False, effect_visibility="automatic-keys")

    def test_effect_visibility_keeps_keys_when_event_is_out_of_range(self):
        self.check_scene(material_children=False, effect_visibility="keys-with-invalid-event")

    def test_effect_visibility_script_write_takes_priority_over_keys(self):
        self.check_scene(material_children=False, effect_visibility="script-overrides-keys")

    def test_system_font_arial_uses_the_configured_font(self):
        self.check_scene(material_children=False, system_font=True)

    def test_utf8_text_uses_the_authored_unicode_glyph(self):
        self.check_scene(material_children=False, text_utf8=True)

    def test_text_glyph_shrinks_with_its_half_scale_parent(self):
        self.check_scene(material_children=False, fractional_text_scale=True)

    def check_scene(self, material_children, *, workshop_alpha=False, camera=None,
                    script_properties=False, script_order=False, puppet_clock=False,
                    varying_width=None, uniform_type=False, effect_visibility=None,
                    system_font=False, text_utf8=False, fractional_text_scale=False):
        binary = Path(BINARY).resolve()
        outer = Path(os.environ["WAYLAND_DISPLAY"])
        if not outer.is_absolute():
            outer = Path(os.environ["XDG_RUNTIME_DIR"]) / outer
        with tempfile.TemporaryDirectory(prefix="lwe-shader-timeline-") as temporary, ExitStack() as processes:
            root = Path(temporary)
            project = root / "scene"
            if camera:
                make_camera_scene(project, camera)
            elif system_font:
                font_config, expected_font = make_system_font_scene(project, root)
            elif text_utf8:
                make_font_comparison_scene(project, comparison_text="脚",
                                           comparison_font="materials/fonts/fixture.ttf")
            elif fractional_text_scale:
                make_fractional_text_scene(project)
            elif effect_visibility:
                make_effect_visibility_scene(project, effect_visibility)
            elif varying_width:
                make_varying_width_scene(project, inactive_declaration=varying_width == "inactive")
            elif uniform_type:
                make_uniform_type_scene(project)
            elif script_properties:
                make_script_properties_scene(project)
            elif script_order:
                make_script_order_scene(project)
            elif puppet_clock:
                make_markerless_puppet_scene(project)
            elif workshop_alpha:
                make_workshop_alpha_scene(project)
            else:
                make_scene(project, material_children)
            env = dict(os.environ, XDG_RUNTIME_DIR=temporary, XDG_CONFIG_HOME=str(root / "config"),
                       WAYLAND_DISPLAY=str(outer), XDG_SESSION_ID="shader-timeline-test")
            for key in ("DISPLAY", "WAYLAND_SOCKET", "NIRI_SOCKET", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(key, None)

            def start(name, args):
                log = processes.enter_context((root / f"{name}.log").open("wb"))
                child = subprocess.Popen(args, env=env, stdout=log, stderr=subprocess.STDOUT)

                def stop():
                    if child.poll() is None:
                        child.terminate()
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait(timeout=5)

                processes.callback(stop)
                return child

            def wait_until(probe, description):
                deadline = time.monotonic() + 6
                while time.monotonic() < deadline:
                    value = probe()
                    if value:
                        return value
                    time.sleep(0.02)
                logs = {p.name: p.read_text(errors="replace") for p in root.glob("*.log")}
                self.fail(f"{description}: {logs}")

            config = root / "niri.kdl"
            config.write_text("hotkey-overlay { skip-at-startup; }\nanimations { off; }\n")
            start("niri", ["niri", "-c", config])
            niri = wait_until(lambda: next(root.glob("niri.*.sock"), None), "niri socket")
            display = wait_until(lambda: next((p for p in root.glob("wayland-*") if p.is_socket()), None),
                                 "Wayland socket")
            env.update(NIRI_SOCKET=str(niri), WAYLAND_DISPLAY=display.name)
            if system_font:
                env.pop("FONTCONFIG_SYSROOT", None)
                env.update(FONTCONFIG_FILE=str(font_config), FONTCONFIG_PATH=str(root))
                if fc_match := shutil.which("fc-match"):
                    match = subprocess.run(
                        [fc_match, "-f", "%{file}", "Arial"], env=env,
                        capture_output=True, text=True, check=True, timeout=5,
                    )
                    self.assertEqual(Path(match.stdout), expected_font)
            daemon = start("daemon", [binary, "--daemon"])
            wait_until(lambda: next(root.glob("we-*/control.sock"), None), "daemon control socket")
            cli = [binary, "--screen-root", "winit"]
            def run_cli(*args):
                result = subprocess.run(cli + list(args), env=env, capture_output=True, text=True, timeout=25)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            run_cli("--assets-dir", project, "--bg", project, "--scaling", "stretch",
                    "--layer", "background", "--fps", "60", "--no-fullscreen-pause",
                    "--noautomute", "--no-audio-processing", "--disable-mouse", "--silent")

            def pixels(points=((45, 48), (115, 48))):
                shot = root / "frame.png"
                shot.unlink(missing_ok=True)
                subprocess.run(["niri", "msg", "action", "screenshot-screen", "--show-pointer",
                                "false", "--path", shot], env=env, check=True, timeout=5)

                def decode():
                    result = subprocess.run(
                        ["ffmpeg", "-v", "error", "-i", shot, "-vf", "scale=160:96:flags=neighbor",
                         "-frames:v", "1", "-pix_fmt", "rgb24", "-threads", "1", "-f", "rawvideo", "-"],
                        capture_output=True, timeout=5,
                    )
                    return result.stdout if result.returncode == 0 else None

                rgb = wait_until(decode, "screenshot pixels")
                offsets = (3 * (160 * y + x) for x, y in points)
                return tuple(tuple(rgb[i:i + 3]) for i in offsets)

            def expect_pixels(points, expected, description):
                actual = None

                def matches():
                    nonlocal actual
                    actual = pixels(points)
                    return actual == expected

                try:
                    wait_until(matches, description)
                except AssertionError as error:
                    raise AssertionError(f"Expected {expected}, got {actual}. {error}") from error

            if fractional_text_scale:
                offsets = [(x, y) for y in range(-11, 11) for x in range(-12, 13)]
                points = [(center + x, 48 + y) for center in (45, 115) for x, y in offsets]
                sizes = ()

                def glyph_size(colors):
                    ink = [(x, y) for (x, y), color in zip(offsets, colors) if color[0] >= 128]
                    if not ink:
                        return (0, 0)
                    xs, ys = zip(*ink)
                    return (max(xs) - min(xs) + 1, max(ys) - min(ys) + 1)

                def parent_scale_visible():
                    nonlocal sizes
                    colors = pixels(points)
                    sizes = (glyph_size(colors[:len(offsets)]), glyph_size(colors[len(offsets):]))
                    return all(14 <= axis <= 17 for axis in sizes[0]) and all(6 <= axis <= 9 for axis in sizes[1])

                try:
                    wait_until(parent_scale_visible, "the child glyph is half the size of the unscaled glyph")
                except AssertionError as error:
                    error.add_note(f"Glyph bounds (unscaled, half-scale): {sizes}")
                    raise
                actual = pixels(((112, 50), (109, 49), (112, 54)))
                self.assertGreaterEqual(actual[0][0], 128, f"Expected visible ink in the shorter stem: {actual}")
                self.assertEqual(actual[1:], (BACKGROUND, BACKGROUND))
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if system_font or text_utf8:
                points = [(x + dx, 48 + dy) for x in (45, 115)
                          for dy in range(-12, 13) for dx in range(-12, 13)]
                counts = ()

                def glyphs_match():
                    nonlocal counts
                    colors = pixels(points)
                    midpoint = len(points) // 2
                    white = (255, 255, 255)
                    reference = {index for index, color in enumerate(colors[:midpoint]) if color == white}
                    comparison = {index for index, color in enumerate(colors[midpoint:]) if color == white}
                    shared = len(reference & comparison)
                    counts = (len(reference), len(comparison), shared)
                    # Allow a small difference at glyph edges after scaling the compositor output.
                    return len(reference) > 40 and shared >= 0.9 * len(reference | comparison)

                try:
                    wait_until(glyphs_match, "the rendered glyphs match")
                except AssertionError as error:
                    raise AssertionError(f"White pixels (reference, comparison, shared): {counts}. {error}") from error
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if effect_visibility:
                swapped_color = (32, 80, 224)
                if effect_visibility in ("owner-event", "hidden-owner-event"):
                    color = swapped_color if effect_visibility == "owner-event" else RECTANGLE
                    points = ((60, 48), (130, 48))
                    expect_pixels(points, (color, BACKGROUND), "the image starts at its authored origin")
                    expect_pixels(points, (BACKGROUND, color), "the effect event reaches its owning image")
                    daemon.terminate()
                    self.assertEqual(daemon.wait(timeout=10), 0)
                    return

                if effect_visibility == "script-overrides-keys":
                    points = ((80, 48), (130, 48))
                    expect_pixels(points, (RECTANGLE, BACKGROUND), "the effect and override cue are initially hidden")
                    run_cli("--set-property", "run_effect=true")
                    expect_pixels(points, (RECTANGLE, RECTANGLE), "an explicit false write overrides the true keys")
                    daemon.terminate()
                    self.assertEqual(daemon.wait(timeout=10), 0)
                    return

                points = ((80, 48), (30, 48))
                resting = (RECTANGLE, BACKGROUND)
                swapped = (swapped_color, BACKGROUND)
                expect_pixels(points, resting, "the initially hidden effect leaves the base image visible")
                if effect_visibility in ("automatic-keys", "keys-with-invalid-event"):
                    time.sleep(0.25)
                    self.assertEqual(pixels(points), resting, "visibility below 0.5 keeps the effect hidden")
                    expect_pixels(points, swapped, "the unnamed visibility track activates the effect at 0.5")
                    daemon.terminate()
                    self.assertEqual(daemon.wait(timeout=10), 0)
                    return
                if effect_visibility == "paused-keys":
                    time.sleep(0.85)
                    self.assertEqual(pixels(points), resting, "visibility keys do not play before the CLI change")
                    run_cli("--set-property", "run_effect=true")
                    expect_pixels(points, swapped, "interpolated visibility keys activate the effect")
                    expect_pixels(points, resting, "the last visibility keys hide the effect again")
                    daemon.terminate()
                    self.assertEqual(daemon.wait(timeout=10), 0)
                    return
                run_cli("--set-property", "run_effect=true")
                expect_pixels(points, swapped, "the effect script activates the pass")
                run_cli("--set-property", "run_effect=false")
                if effect_visibility == "timeline":
                    time.sleep(0.6)
                    self.assertEqual(pixels(points), swapped, "releasing the property keeps the frame-zero effect")
                    run_cli("--set-property", "run_effect=true")
                    time.sleep(0.6)
                    self.assertEqual(pixels(points), swapped, "playing again does not duplicate the frame-zero event")
                else:
                    expect_pixels(points, resting, "the effect script restores the base image")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if uniform_type:
                expect_pixels(((30, 48), (80, 48)), (BACKGROUND, (0, 255, 255)),
                              "the linked fragment uniform receives the material value and shader default")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if varying_width:
                points = ((30, 48), (60, 48), (100, 48), (130, 48))
                expect_pixels(points, (BACKGROUND, (255, 0, 0), (0, 255, 0), BACKGROUND),
                              "the fragment receives the authored XY coordinates")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if puppet_clock:
                points = ((74, 48), (105, 48))
                expect_pixels(points, (RECTANGLE, BACKGROUND), "the paused puppet starts at its first key")
                run_cli("--set-property", "rate=1")
                expect_pixels(points, (BACKGROUND, RECTANGLE), "the markerless puppet advances to its second key")
                run_cli("--set-property", "rate=0")
                time.sleep(0.15)
                stopped = pixels(points)
                time.sleep(0.2)
                self.assertEqual(pixels(points), stopped, "the puppet moved after its clock was paused")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if script_order:
                points = ((45, 48), (115, 48))
                resting = (BACKGROUND, BACKGROUND)
                expect_pixels(points, resting, "both scripted images are initially hidden")
                run_cli("--set-property", "go=true")
                expect_pixels(points, (BACKGROUND, RECTANGLE),
                              "hidden timeline event and authored-order updates reach the same frame")
                run_cli("--set-property", "go=false")
                expect_pixels(points, resting, "the live property update hides the cue")
                run_cli("--set-property", "go=true")
                expect_pixels(points, (BACKGROUND, RECTANGLE), "the live property update restores the cue")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if script_properties:
                points = ((45, 48), (115, 48))
                resting = (BACKGROUND, BACKGROUND)
                expect_pixels(points, resting, "script property cues are initially hidden")
                run_cli("--set-property", "showformat=true")
                expect_pixels(points, (RECTANGLE, RECTANGLE), "Image SceneScript receives exact string and Vec3 values")
                run_cli("--set-property", "showformat=false")
                expect_pixels(points, resting, "the running CLI property hides both cues again")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera == "scripted-transforms":
                points = [(x, 48) for x in (56, 80, 96, 120, 70, 88, 76)]
                resting = (BACKGROUND, RECTANGLE, BACKGROUND, BACKGROUND, RECTANGLE, RECTANGLE, RECTANGLE)
                moved = (RECTANGLE, BACKGROUND, RECTANGLE) + (BACKGROUND,) * 4
                zoomed = (BACKGROUND,) * 4 + (RECTANGLE, RECTANGLE, BACKGROUND)
                expect_pixels(points, resting, "the static camera starts at its authored transform")
                run_cli("--set-property", "cameraenabled=true")
                expect_pixels(points, moved, "SceneScript pans the static camera and verifies the updated transform")
                run_cli("--set-property", "go=1")
                expect_pixels(points, zoomed, "SceneScript changes only the static camera zoom")
                run_cli("--set-property", "cameraenabled=false")
                expect_pixels(points, resting, "SceneScript restores the original camera transform")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera in ("path-depth", "path-parent-depth"):
                # The card at Z=-24 projects about 21 pixels to the left.
                points = ((59, 48), (70, 48), (80, 48), (90, 48), (101, 48), (80, 58))
                neutral = (BACKGROUND, DEPTH_RECTANGLE, DEPTH_RECTANGLE, DEPTH_RECTANGLE,
                           BACKGROUND, BACKGROUND)
                tilted = (DEPTH_RECTANGLE, BACKGROUND, RECTANGLE, BACKGROUND, BACKGROUND, BACKGROUND)
                expect_pixels(points, neutral, "the rectangles overlap under the neutral view")
                run_cli("--set-property", "cameraenabled=true")
                expect_pixels(points, tilted, "tilted camera separates rectangles with different Z origins")
                run_cli("--set-property", "cameraenabled=false")
                expect_pixels(points, neutral, "hiding the tilted camera restores the overlap")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera == "path-tilt":
                # A 60-degree tilt reduces the 32-pixel half-width to 16 pixels.
                points = ((66, 48), (94, 48), (60, 48), (100, 48), (80, 33), (80, 63),
                          (80, 28), (80, 68), (46, 48), (114, 48))
                neutral = (RECTANGLE,) * 6 + (BACKGROUND,) * 4
                tilted = (RECTANGLE, RECTANGLE, BACKGROUND, BACKGROUND,
                          RECTANGLE, RECTANGLE) + (BACKGROUND,) * 4
                expect_pixels(points, neutral, "rectangle under the neutral orthographic view")
                run_cli("--set-property", "cameraenabled=true")
                expect_pixels(points, tilted, "camera path center foreshortens the rectangle horizontally")
                run_cli("--set-property", "cameraenabled=false")
                expect_pixels(points, neutral, "hiding the path camera restores the rectangle's width")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera == "path":
                points = [(x, 48) for x in (20, 40, 56, 66, 80, 94, 103)]
                neutral = (BACKGROUND,) * 3 + (RECTANGLE,) * 3 + (BACKGROUND,)
                early = (BACKGROUND,) * 4 + (RECTANGLE,) + (BACKGROUND,) * 2
                middle = (BACKGROUND,) * 2 + (RECTANGLE,) * 3 + (BACKGROUND,) * 2
                end = (RECTANGLE,) * 4 + (BACKGROUND,) * 3
                expect_pixels(points, neutral, "the hidden camera leaves the neutral projection")
                run_cli("--set-property", "cameraenabled=true")
                expect_pixels(points, early, "the selected camera uses the first path keys")
                expect_pixels(points, middle, "middle camera path eye and zoom keys")
                run_cli("--set-property", "cameraenabled=false")
                expect_pixels(points, neutral, "hiding the path camera restores the neutral projection")
                time.sleep(2.2)
                run_cli("--set-property", "cameraenabled=true")

                def resumed_image():
                    frame = pixels(points)
                    return frame if frame != neutral else None

                resumed = wait_until(resumed_image, "the camera path is visible again")
                self.assertEqual(resumed, middle, "the camera path resumes at its paused position")
                expect_pixels(points, end, "final camera path eye and zoom keys")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera == "rotation":
                # Inverse camera rotation moves the right-hand rectangle down around the screen center.
                points = ((108, 48), (117, 48), (80, 76), (80, 85),
                          (87, 76), (80, 20), (80, 48))
                resting = (RECTANGLE, RECTANGLE) + (BACKGROUND,) * 5
                rotated = (BACKGROUND, BACKGROUND, RECTANGLE, RECTANGLE) + (BACKGROUND,) * 3
                expect_pixels(points, resting, "camera at the paused rotation")
                time.sleep(0.6)
                self.assertEqual(pixels(points), resting, "camera rotation must start paused")
                run_cli("--set-property", "go=1")
                expect_pixels(points, rotated, "camera rotates the wallpaper around the viewport center")
                run_cli("--set-property", "cameraenabled=false")
                expect_pixels(points, resting, "hiding the camera restores the original rotation")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera == "pan":
                center = (80, 48)
                pan_y = 60
                zoomed_y = 72
                pan_points = (center, (56, pan_y), (56, 48), (56, 96 - pan_y), (104, pan_y))
                resting = (RECTANGLE,) + (BACKGROUND,) * 4
                expect_pixels(pan_points, resting, "camera at the paused origin")
                time.sleep(0.6)
                self.assertEqual(pixels(pan_points), resting, "camera pan must start paused")
                run_cli("--set-property", "go=1")
                expect_pixels(pan_points, (BACKGROUND, RECTANGLE, BACKGROUND, BACKGROUND, BACKGROUND),
                              "camera pan moves the rectangle opposite the camera origin")
                run_cli("--set-property", "layerzoom=2")
                zoom_points = ((12, zoomed_y), (32, zoomed_y + 12), (52, zoomed_y),
                               (4, zoomed_y), (60, zoomed_y), center)
                expect_pixels(zoom_points, (RECTANGLE,) * 3 + (BACKGROUND,) * 3,
                              "zoom scales the camera offset and the rectangle")
                run_cli("--set-property", "cameraenabled=false")
                expect_pixels(pan_points, resting, "hiding the camera resets pan and zoom")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera == "general-zoom":
                distances = (12, 18, 23, 28, 34, 44, 56)
                points = [(80, 48)] + [
                    (x, 48) for distance in distances for x in (80 - distance, 80 + distance)
                ]

                def expect_extent(active_pairs, description):
                    expected = ((RECTANGLE,) * (1 + 2 * active_pairs)
                                + (BACKGROUND,) * (2 * (len(distances) - active_pairs)))
                    expect_pixels(points, expected, description)

                expect_extent(2, "neutral common and selected camera zoom")
                run_cli("--set-property", "go=1")
                expect_extent(5, "selected camera zoom at 2 with neutral common zoom")
                run_cli("--set-property", "zoomlevel=0.75")
                expect_extent(4, "0.75 common zoom combined with 2 selected camera zoom")
                run_cli("--set-property", "cameraenabled=false")
                expect_extent(1, "hidden camera leaves common zoom at 0.75")
                run_cli("--set-property", "zoomlevel=1.25")
                expect_extent(3, "runtime common zoom at 1.25 with hidden camera")
                run_cli("--set-property", "cameraenabled=true")
                expect_extent(6, "restored camera combines with 1.25 common zoom")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            if camera == "zoom":
                points = ((80, 48), (20, 48), (140, 48), (80, 16), (80, 80),
                          (12, 48), (148, 48), (80, 8), (80, 88))
                resting = (RECTANGLE,) + (BACKGROUND,) * 8
                zoomed = (RECTANGLE,) * 5 + (BACKGROUND,) * 4
                wait_until(lambda: pixels(points) == resting, "camera at neutral zoom")
                time.sleep(0.6)
                self.assertEqual(pixels(points), resting, "camera timeline must start paused")
                run_cli("--set-property", "go=1")
                expect_pixels(points, zoomed, "camera zoom on the orthographic viewport")
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return

            resting = (BACKGROUND, BACKGROUND) if workshop_alpha else (BACKGROUND, STATIC)
            self.assertEqual(pixels(), resting)
            run_cli("--set-property", "go=1")
            if workshop_alpha:
                def animating():
                    left, right = pixels()
                    return left != BACKGROUND and right == RECTANGLE

                wait_until(animating, "frame-zero cue and interpolated alpha")
                actual = None

                def completed():
                    nonlocal actual
                    actual = pixels()
                    return actual == (BACKGROUND, RECTANGLE)

                try:
                    wait_until(completed, "completed alpha track")
                except AssertionError as error:
                    raise AssertionError(f"Last frame: {actual}. {error}") from error
                run_cli("--set-property", "go=0")
                run_cli("--set-property", "go=1")
                self.assertEqual(pixels(), (BACKGROUND, RECTANGLE))
                daemon.terminate()
                self.assertEqual(daemon.wait(timeout=10), 0)
                return
            actual = None

            def check_final_frame():
                nonlocal actual
                actual = pixels()
                return actual == (ANIMATED, STATIC)

            try:
                wait_until(check_final_frame, "animated pixels")
            except AssertionError as error:
                raise AssertionError(f"Expected {(ANIMATED, STATIC)}, got {actual}. {error}") from error
            daemon.terminate()
            self.assertEqual(daemon.wait(timeout=10), 0)
