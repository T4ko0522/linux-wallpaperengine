#include "wallpaperengine/scene.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static lwe_string string (const char* text) { return (lwe_string) { text, strlen (text) }; }

static void ok (lwe_status result) {
    if (result != LWE_OK) {
	char message[1024];
	lwe_scene_error (message, sizeof (message));
	fprintf (stderr, "ABI error %d: %s\n", result, message);
    }
    assert (result == LWE_OK);
}

static void* resolve_gl (void* userdata, const char* name) {
    (void)userdata;
    return (void*)glfwGetProcAddress (name);
}

static void check_artwork (
    const char* step, lwe_scene* scene, const lwe_scene_target* target, lwe_string url, const unsigned char expected[4]
) {
    lwe_scene_update update = {
	.struct_size = sizeof (update),
	.generation = 1,
	.media_available = 1,
	.artwork_url = url,
    };
    ok (lwe_scene_update_frame (scene, &update));
    ok (lwe_scene_render (scene, target));

    unsigned char pixel[4];
    glBindFramebuffer (GL_FRAMEBUFFER, target->framebuffer);
    glReadPixels (80, 48, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
    if (memcmp (pixel, expected, sizeof (pixel)) != 0) {
	fprintf (
	    stderr, "%s rendered %u %u %u %u, expected %u %u %u %u\n", step, pixel[0], pixel[1], pixel[2], pixel[3],
	    expected[0], expected[1], expected[2], expected[3]
	);
	assert (0);
    }
}

int main (int argc, char** argv) {
    assert (argc == 3);
    const char* platform = getenv ("LWE_TEST_GL_PLATFORM");
    if (platform) {
	assert (strcmp (platform, "x11") == 0 || strcmp (platform, "wayland") == 0);
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
	glfwInitHint (GLFW_PLATFORM, strcmp (platform, "wayland") == 0 ? GLFW_PLATFORM_WAYLAND : GLFW_PLATFORM_X11);
#else
	fprintf (stderr, "Explicit GL platform selection requires GLFW 3.4\n");
	return 1;
#endif
    }
    assert (glfwInit ());
    glfwWindowHint (GLFW_VISIBLE, GLFW_FALSE);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MAJOR, 3);
    glfwWindowHint (GLFW_CONTEXT_VERSION_MINOR, 3);
    GLFWwindow* window = glfwCreateWindow (160, 96, "ABI media test", NULL, NULL);
    assert (window);
    glfwMakeContextCurrent (window);

    const lwe_scene_options options = {
	.struct_size = sizeof (options),
	.abi_version = LWE_SCENE_ABI_VERSION,
	.generation = 1,
	.project_directory = string (argv[1]),
	.assets_directory = string (argv[2]),
	.width = 160,
	.height = 96,
	.get_proc_address = resolve_gl,
    };
    lwe_scene* scene = NULL;
    lwe_scene* other_scene = NULL;
    ok (lwe_scene_create (&options, &scene));
    ok (lwe_scene_create (&options, &other_scene));

    GLuint fbo, texture;
    glGenFramebuffers (1, &fbo);
    glGenTextures (1, &texture);
    glBindTexture (GL_TEXTURE_2D, texture);
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, 160, 96, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    glBindFramebuffer (GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    assert (glCheckFramebufferStatus (GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);
    const lwe_scene_target target = { sizeof (target), fbo, 0 };

    const size_t url_capacity = sizeof ("file:///cover.ppm") + strlen (argv[1]);
    char* url = malloc (url_capacity);
    assert (url);
    snprintf (url, url_capacity, "file://%s/cover.ppm", argv[1]);
    const unsigned char fallback[4] = { 224, 80, 32, 255 };
    const unsigned char artwork[4] = { 32, 112, 64, 255 };
    check_artwork ("Initial fallback", scene, &target, string (""), fallback);
    // A second session on the same context keeps its own media snapshot.
    check_artwork ("Artwork in second session", other_scene, &target, string (url), artwork);
    check_artwork ("Artwork after fallback", scene, &target, string (url), artwork);
    check_artwork ("Fallback after clearing second session", other_scene, &target, string (""), fallback);
    check_artwork ("Fallback after clearing first session", scene, &target, string (""), fallback);
    check_artwork ("Restored artwork", scene, &target, string (url), artwork);
    ok (lwe_scene_stop (scene));
    check_artwork ("Artwork after stopping first session", other_scene, &target, string (url), artwork);

    free (url);
    ok (lwe_scene_destroy (&scene));
    ok (lwe_scene_destroy (&other_scene));
    glDeleteFramebuffers (1, &fbo);
    glDeleteTextures (1, &texture);
    glfwDestroyWindow (window);
    glfwTerminate ();
    return 0;
}
