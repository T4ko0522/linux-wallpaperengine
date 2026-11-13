#include <fontconfig/fontconfig.h>
#include <string.h>

// Keep the owner reachable to distinguish encoded offsets from lost ownership.
static FcConfig* config;

int main (int argc, char** argv) {
    static const FcChar8 xml[] = "<fontconfig><selectfont><rejectfont><pattern>"
				 "<patelt name=\"weight\"><int>80</int></patelt>"
				 "</pattern></rejectfont></selectfont></fontconfig>";
    if (argc != 2 || (strcmp (argv[1], "keep") && strcmp (argv[1], "destroy"))) {
	return 2;
    }
    config = FcConfigCreate ();
    if (!config || !FcConfigParseAndLoadFromMemory (config, xml, FcTrue)) {
	return 3;
    }
    if (!strcmp (argv[1], "destroy")) {
	FcConfigDestroy (config);
	config = NULL;
    }
    return 0;
}
