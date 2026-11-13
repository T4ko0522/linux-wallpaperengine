// Standalone ASan/LSan probe; no graphics context, Scene, or monitor reconfiguration.
#define GLFW_INCLUDE_NONE
#include <GLFW/glfw3.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void error (int code, const char* message) { fprintf (stderr, "GLFW %d: %s\n", code, message); }

int main (int argc, char** argv) {
    if (argc < 2 || argc > 3 || (argc == 3 && strcmp (argv[2], "disable"))) {
	return 2;
    }
    char* end;
    long count = strtol (argv[1], &end, 10);
    if (*end || count < 1 || count > 10000) {
	return 2;
    }
    glfwSetErrorCallback (error);
    glfwInitHint (GLFW_PLATFORM, GLFW_PLATFORM_WAYLAND);
    if (argc == 3) {
	glfwInitHint (GLFW_WAYLAND_LIBDECOR, GLFW_WAYLAND_DISABLE_LIBDECOR);
    }
    if (!glfwInit ()) {
	return 2;
    }
    glfwWindowHint (GLFW_CLIENT_API, GLFW_NO_API);
    glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
    for (int i = 0; i < count; ++i) {
	GLFWwindow* window = glfwCreateWindow (64, 64, "lifetime", NULL, NULL);
	if (!window) {
	    glfwTerminate ();
	    return 3;
	}
	glfwPollEvents ();
	glfwDestroyWindow (window);
    }
    glfwTerminate ();
    return 0;
}
