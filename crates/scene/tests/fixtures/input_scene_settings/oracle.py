"""GL-free oracle: extract current parseScene and SceneData, omit objects/Project.
Use production JSON, DynamicValueParser, UserSettingParser and DynamicValue.
Only an unused ScriptEngine include is stripped; property map is empty, never bound.
"""
import pathlib, subprocess, json, resource, signal
root=pathlib.Path('.')
out=root/'.cache/rewrite/p3-scene-settings'
fixtures=root/'crates/scene/tests/fixtures/input_scene_settings'
resource.setrlimit(resource.RLIMIT_CORE,(0,0))
p=root/'src/WallpaperEngine/Data'
source=(p/'Parsers/WallpaperParser.cpp').read_text()
body=source.split('const auto camera =',1)[1].split('\nVideoUniquePtr',1)[0]
body='const auto camera ='+body
body=body.replace('const auto& properties = project.properties;', 'const Properties properties;')
start=body.index('return std::make_unique <Scene> (')
end=body.index('SceneData {',start)
body=body[:start]+'return '+body[end:]
body=body.replace('parseObjects (objects, project)','0').replace('    );','    ;')
struct=(p/'Model/Wallpaper.h').read_text().split('struct SceneData {',1)[1].split('\nclass Scene final',1)[0]
struct='struct SceneData {'+struct.replace('ObjectList objects;', 'int objects;')
dynamic=(p/'Model/DynamicValue.cpp').read_text().replace('#include "WallpaperEngine/Scripting/ScriptEngine.h"','')
(out/'DynamicValue.cpp').write_text(dynamic)
code='''#include "WallpaperEngine/Data/JSON.h"
#include "WallpaperEngine/Data/Model/UserSetting.h"
#include <iostream>
using namespace WallpaperEngine::Data::Model;
using WallpaperEngine::Data::JSON::JSON;
'''+struct+'\nSceneData parse(const JSON& scene) {\n'+body+'''
JSON setting(UserSettingUniquePtr& s) {
 auto& v=*s->value;
 JSON data;
 switch(v.getType()) {
 case DynamicValue::Null: data=nullptr; break;
 case DynamicValue::Boolean: data=v.getBool(); break;
 case DynamicValue::Int: data=v.getInt(); break;
 case DynamicValue::Float: data=v.getFloat(); break;
 case DynamicValue::String: data=v.getString(); break;
 case DynamicValue::Vec2: data={v.getVec2().x,v.getVec2().y}; break;
 case DynamicValue::Vec3: data={v.getVec3().x,v.getVec3().y,v.getVec3().z}; break;
 case DynamicValue::Vec4: data={v.getVec4().x,v.getVec4().y,v.getVec4().z,v.getVec4().w}; break;
 }
 JSON props=JSON::object();
 for(auto& [k,p]:v.getProperties()) props[k]=setting(p);
 JSON result={{"type",v.getType()},{"value",data},{"script",v.getScriptSource()?JSON(*v.getScriptSource()):JSON(nullptr)},{"properties",props}};
 result["condition"]=s->condition?JSON{{"name",s->condition->name},{"condition",s->condition->condition}}:JSON(nullptr);
 return result;
}
int main() {
 try { JSON input; std::cin>>input; auto s=parse(input); auto& c=s.camera;
 JSON result={{"center",{c.configuration.center.x,c.configuration.center.y,c.configuration.center.z}},
 {"eye",{c.configuration.eye.x,c.configuration.eye.y,c.configuration.eye.z}},
 {"up",{c.configuration.up.x,c.configuration.up.y,c.configuration.up.z}},
 {"projection",{c.projection.width,c.projection.height,c.projection.isAuto}}, {"camerapreview",c.preview}};
'''
fields={'ambientcolor':'s.colors.ambient','skylightcolor':'s.colors.skylight','clearcolor':'s.colors.clear','camerafade':'c.fade','bloom':'c.bloom.enabled','bloomstrength':'c.bloom.strength','bloomthreshold':'c.bloom.threshold','cameraparallax':'c.parallax.enabled','cameraparallaxamount':'c.parallax.amount','cameraparallaxdelay':'c.parallax.delay','cameraparallaxmouseinfluence':'c.parallax.mouseInfluence','camerashake':'c.shake.enabled','camerashakeamplitude':'c.shake.amplitude','camerashakeroughness':'c.shake.roughness','camerashakespeed':'c.shake.speed','nearz':'c.projection.nearz','farz':'c.projection.farz','fov':'c.projection.fov'}
code+=''.join(f'result["{k}"]=setting({v});\n' for k,v in fields.items())
code+='std::cout<<result.dump(); } catch(const std::exception& e) { std::cerr<<e.what(); std::cout<<"\\\"rejected\\\""; } }'
(out/'oracle.cpp').write_text(code)
subprocess.run(['c++','-std=c++20','-Isrc','-Isrc/External/json/include','-Isrc/WallpaperEngine/Data/Model',str(out/'oracle.cpp'),str(out/'DynamicValue.cpp'),str(p/'Parsers/DynamicValueParser.cpp'),str(p/'Parsers/UserSettingParser.cpp'),str(p/'JSON.cpp'),str(p/'Builders/ColorBuilder.cpp'),'src/WallpaperEngine/Logging/Log.cpp','-o',str(out/'oracle')],check=True)
results=[]; diagnostics=[]
for case in json.loads((fixtures/'scenes.json').read_text()):
 r=subprocess.run([str(out/'oracle')],input=json.dumps(case),text=True,capture_output=True)
 if r.returncode:
  assert r.returncode == -signal.SIGABRT and ('type_error' in r.stderr or 'Invalid vector format' in r.stderr),r.stderr
 diagnostics.append({'returncode':r.returncode,'stderr':r.stderr})
 results.append(json.loads(r.stdout) if r.returncode==0 else 'rejected')
(out/'oracle.json').write_text(json.dumps(results,indent=2)+'\n')
(out/'oracle-diagnostics.json').write_text(json.dumps(diagnostics,indent=2)+'\n')
print(f'{len(results)} cases')
# Intentional differences are observed separately, never folded into equality.
differences=[]
for case in json.loads((fixtures/'differences.json').read_text()):
 r=subprocess.run([str(out/'oracle')],input=json.dumps(case),text=True,capture_output=True,check=True)
 differences.append(json.loads(r.stdout))
(out/'differences-cpp.json').write_text(json.dumps(differences,indent=2)+'\n')
