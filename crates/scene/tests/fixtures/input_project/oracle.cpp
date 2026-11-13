#include "WallpaperEngine/Data/Parsers/PropertyParser.h"
#include "WallpaperEngine/Data/Model/Property.h"
#include "WallpaperEngine/Data/Parsers/ProjectParser.h"
#include "WallpaperEngine/Data/Model/Wallpaper.h"
#include <bit>
#include <fstream>
#include <iostream>
using namespace WallpaperEngine::Data;
int main(int argc,char**argv) {
 if(argc!=2) return 2;
 std::ifstream stream(argv[1]); JSON::JSON input=JSON::JSON::parse(stream); nlohmann::json result=nlohmann::json::object();
 if(input.is_array()) {
  nlohmann::json projects=nlohmann::json::array();
  for(const auto& data:input) {
   try {
    const auto p=Parsers::ProjectParser::parse(data,nullptr);
    nlohmann::json workshopId=p->workshopId;
    if (!data.contains("workshopid") || (!data["workshopid"].is_string() && !data["workshopid"].is_number())) {
     if (!p->workshopId.starts_with('-')) return 3;
     workshopId=nullptr;
    }
    projects.push_back({{"type",p->type==Model::Project::Type_Web ? "web" : "video"},{"title",p->title},{"file",p->wallpaper->filename},{"audio",p->supportsAudioProcessing},{"workshopid",workshopId},{"properties",p->properties.size()}});
   } catch(const std::exception&) {projects.push_back("rejected");}
  }
  std::cout<<projects.dump(2)<<'\n';return 0;
 }
 for(const auto& [name,data]:input.items()) {
  try {
   const auto p=Parsers::PropertyParser::parse(data,name);
   if(!p) {result[name]="ignored";continue;}
   if(name=="bool") result[name]=p->getBool();
   else if(name=="date"||name=="directory"||name.starts_with("text_")) result[name]=p->toString();
   else if(name=="slider") result[name]=p->getFloat();
   else if(name=="color"||name=="rgb") {const auto c=Builders::ColorBuilder::parse(data["value"]);result[name]={c.r,c.g,c.b,c.a};}
   else if(name=="badcolor") result[name]="accepted";
   else {const auto c=p->as<Model::PropertyCombo>();result[name]={{"key",c->getString()},{"label",c->getSelectedOption()->label}};}
   if(name=="roundtrip") result[name]["initial_bits"]=std::bit_cast<uint64_t>(data["value"].get<double>());
  } catch(const std::exception&) {result[name]="rejected";}
 }
 std::cout<<result.dump(2)<<'\n';
}
