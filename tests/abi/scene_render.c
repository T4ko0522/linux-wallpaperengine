#include "wallpaperengine/scene.h"
#include <GL/glew.h>
#include <GLFW/glfw3.h>
#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static lwe_string string (const char* value) { return (lwe_string) { value, strlen (value) }; }
static void ok (lwe_status result) {
    if (result != LWE_OK) {
	char message[1024];
	lwe_scene_error (message, sizeof (message));
	fprintf (stderr, "ABI error %d: %s\n", result, message);
    }
    assert (result == LWE_OK);
}
static void invalid_property (lwe_scene* scene, const char* name, const char* value) {
    const lwe_status status = lwe_scene_set_property (scene, string (name), string (value));
    if (status != LWE_INVALID_ARGUMENT) {
	fprintf (stderr, "Expected invalid property %s=%s, got status %d\n", name, value, status);
    }
    assert (status == LWE_INVALID_ARGUMENT);
    assert (lwe_scene_error (NULL, 0) > 1);
}
static void* resolve_gl (void* userdata, const char* name) {
    (void)userdata;
    return (void*)glfwGetProcAddress (name);
}
static unsigned visible_pixels (GLuint framebuffer) {
    unsigned char pixels[160 * 96 * 4];
    glBindFramebuffer (GL_FRAMEBUFFER, framebuffer);
    glReadPixels (0, 0, 160, 96, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
    unsigned count = 0;
    for (size_t i = 0; i < sizeof (pixels); i += 4) {
	if (pixels[i] != 51 || pixels[i + 1] != 102 || pixels[i + 2] != 204) {
	    ++count;
	}
    }
    return count;
}
static void* wrong_thread (void* handle) {
    assert (lwe_scene_stop (handle) == LWE_WRONG_THREAD);
    return NULL;
}

static void expect_parallax_pixel (const lwe_scene_target* target, GLint x, GLint y, const unsigned char expected[4]) {
    unsigned char pixel[4];
    glBindFramebuffer (GL_FRAMEBUFFER, target->framebuffer);
    glReadPixels (x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
    if (memcmp (pixel, expected, sizeof (pixel)) != 0) {
	fprintf (stderr, "parallax pixel at (%d, %d): %u, %u, %u, %u\n", x, y, pixel[0], pixel[1], pixel[2], pixel[3]);
    }
    assert (memcmp (pixel, expected, sizeof (pixel)) == 0);
}

static void render_parallax_frame (lwe_scene* scene, const lwe_scene_target* target, const lwe_scene_update* update) {
    ok (lwe_scene_update_frame (scene, update));
    ok (lwe_scene_render (scene, target));
}

static void parallax (const lwe_scene_options* options, const lwe_scene_target* target) {
    lwe_scene* scene = NULL;
    ok (lwe_scene_create (options, &scene));
    lwe_scene_update update = { 0 };
    update.struct_size = sizeof (update);
    update.generation = options->generation;
    update.delta_time = 0.5f;
    const unsigned char rectangle[] = { 224, 80, 32, 255 };
    const unsigned char background[] = { 51, 102, 204, 255 };

    update.mouse_x = -1.0f;
    update.mouse_y = -1.0f;
    render_parallax_frame (scene, target, &update);
    expect_parallax_pixel (target, 55, 48, rectangle);
    expect_parallax_pixel (target, 39, 19, rectangle);
    expect_parallax_pixel (target, 40, 19, rectangle);

    update.mouse_x = 160.0f;
    update.mouse_y = 24.0f;
    render_parallax_frame (scene, target, &update);
    expect_parallax_pixel (target, 55, 48, background);
    expect_parallax_pixel (target, 69, 24, rectangle);
    expect_parallax_pixel (target, 70, 19, rectangle);
    expect_parallax_pixel (target, 85, 19, rectangle);
    expect_parallax_pixel (target, 39, 19, background);

    update.mouse_x = -1.0f;
    update.mouse_y = -1.0f;
    render_parallax_frame (scene, target, &update);
    expect_parallax_pixel (target, 55, 48, rectangle);
    expect_parallax_pixel (target, 39, 19, rectangle);
    expect_parallax_pixel (target, 40, 19, rectangle);

    update.mouse_x = 160.0f;
    update.mouse_y = 48.0f;
    render_parallax_frame (scene, target, &update);
    expect_parallax_pixel (target, 55, 48, background);

    ok (lwe_scene_set_property (scene, string ("parallax"), string ("false")));
    render_parallax_frame (scene, target, &update);
    expect_parallax_pixel (target, 55, 48, rectangle);
    ok (lwe_scene_destroy (&scene));
}

int main (int argc, char** argv) {
    assert (argc == 8);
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
    GLFWwindow* window = glfwCreateWindow (160, 96, "ABI test", NULL, NULL);
    assert (window);
    glfwMakeContextCurrent (window);
    glewExperimental = GL_TRUE;
    const GLenum glewResult = glewInit ();
    assert (glewResult == GLEW_OK || glewResult == GLEW_ERROR_NO_GLX_DISPLAY);
#if GLFW_VERSION_MAJOR > 3 || (GLFW_VERSION_MAJOR == 3 && GLFW_VERSION_MINOR >= 4)
    const char* actual_platform = glfwGetPlatform () == GLFW_PLATFORM_WAYLAND ? "wayland" : "x11";
#else
    const char* actual_platform = "GLFW default";
#endif
    printf (
	"platform=%s renderer=%s version=%s\n", actual_platform, glGetString (GL_RENDERER), glGetString (GL_VERSION)
    );
    fflush (stdout);
    glGetError ();

    GLuint fbo, texture;
    glGenFramebuffers (1, &fbo);
    glGenTextures (1, &texture);
    glBindTexture (GL_TEXTURE_2D, texture);
    glTexImage2D (GL_TEXTURE_2D, 0, GL_RGBA8, 160, 96, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    glBindFramebuffer (GL_FRAMEBUFFER, fbo);
    glFramebufferTexture2D (GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    assert (glCheckFramebufferStatus (GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);
    lwe_scene_options options = { 0 };
    options.struct_size = sizeof (options);
    options.abi_version = LWE_SCENE_ABI_VERSION;
    options.generation = 42;
    options.unix_time_ms = 1700000000123LL;
    options.get_proc_address = resolve_gl;
    options.project_directory = string (argv[1]);
    options.assets_directory = string (argv[2]);
    options.width = 160;
    options.height = 96;
    lwe_scene_target target = { sizeof (target), fbo, 0 };
    for (unsigned iteration = 0; iteration < 12; ++iteration) {
	lwe_scene* scene = NULL;
	ok (lwe_scene_create (&options, &scene));
	pthread_t thread;
	assert (pthread_create (&thread, NULL, wrong_thread, scene) == 0);
	assert (pthread_join (thread, NULL) == 0);
	lwe_scene_update update = { 0 };
	update.struct_size = sizeof (update);
	update.generation = 41;
	assert (lwe_scene_update_frame (scene, &update) == LWE_STALE_GENERATION);
	update.generation = 42;
	update.unix_time_ms = 8640000000000001LL;
	assert (lwe_scene_update_frame (scene, &update) == LWE_INVALID_ARGUMENT);
	update.unix_time_ms = 1700000000223LL;
	update.time = 1;
	update.delta_time = 1.0f / 60;
	ok (lwe_scene_update_frame (scene, &update));
	ok (lwe_scene_render (scene, &target));
	glBindFramebuffer (GL_FRAMEBUFFER, fbo);
	unsigned char pixel[4];
	glReadPixels (80, 48, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
	assert (pixel[0] == 51 && pixel[1] == 102 && pixel[2] == 204);
	assert (lwe_scene_resize (scene, 0, 96) == LWE_INVALID_ARGUMENT);
	ok (lwe_scene_resize (scene, 80, 48));
	ok (lwe_scene_update_frame (scene, &update));
	ok (lwe_scene_render (scene, &target));
	if (iteration == 0) {
	    invalid_property (scene, "missing", "1");
	    ok (lwe_scene_set_property (scene, string ("theme"), string ("night")));
	    invalid_property (scene, "theme", "dusk");
	    ok (lwe_scene_set_property (scene, string ("intensity"), string ("+2.5e0")));
	    invalid_property (scene, "intensity", "NaN");
	    invalid_property (scene, "intensity", "inf");
	    invalid_property (scene, "intensity", "2.5px");
	    invalid_property (scene, "intensity", "1e30");
	    ok (lwe_scene_set_property (scene, string ("enabled"), string ("1")));
	    ok (lwe_scene_set_property (scene, string ("enabled"), string ("false")));
	    invalid_property (scene, "enabled", "maybe");
	}
	ok (lwe_scene_set_property (scene, string ("backgroundcolor"), string ("1.0 0.0 0.0")));
	if (iteration == 0) {
	    invalid_property (scene, "backgroundcolor", "garbage 0.0 0.0");
	    invalid_property (scene, "backgroundcolor", "0.0 1.0 0.0 1.0 garbage");
	    invalid_property (scene, "backgroundcolor", "#01ffzz");
	}
	ok (lwe_scene_update_frame (scene, &update));
	ok (lwe_scene_render (scene, &target));
	glBindFramebuffer (GL_FRAMEBUFFER, fbo);
	glReadPixels (40, 24, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
	assert (pixel[0] == 255 && pixel[1] == 0 && pixel[2] == 0);
	glReadPixels (120, 72, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
	assert (pixel[0] == 51 && pixel[1] == 102 && pixel[2] == 204);
	if (iteration == 0) {
	    const char* colors[] = { "#f00", "#ff0000", "#f008", "#ff000080", "#ff0000ff" };
	    for (size_t i = 0; i < sizeof (colors) / sizeof (colors[0]); ++i) {
		ok (lwe_scene_set_property (scene, string ("backgroundcolor"), string ("0.0 1.0 0.0")));
		ok (lwe_scene_set_property (scene, string ("backgroundcolor"), string (colors[i])));
		ok (lwe_scene_update_frame (scene, &update));
		ok (lwe_scene_render (scene, &target));
		glBindFramebuffer (GL_FRAMEBUFFER, fbo);
		glReadPixels (40, 24, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
		assert (pixel[0] == 255 && pixel[1] == 0 && pixel[2] == 0);
	    }
	}
	ok (lwe_scene_stop (scene));
	ok (lwe_scene_stop (scene));
	assert (lwe_scene_update_frame (scene, &update) == LWE_STOPPED);
	assert (lwe_scene_render (scene, &target) == LWE_STOPPED);
	assert (glIsFramebuffer (fbo));
	ok (lwe_scene_destroy (&scene));
	assert (scene == NULL);
    }
    options.project_directory = string (argv[4]);
    options.assets_directory = string (argv[4]);
    for (unsigned iteration = 0; iteration < 3; ++iteration) {
	lwe_scene* image = NULL;
	ok (lwe_scene_create (&options, &image));
	glBindFramebuffer (GL_FRAMEBUFFER, fbo);
	glColorMask (GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
	glClearColor (0, 0, 0, 0);
	glClear (GL_COLOR_BUFFER_BIT);
	lwe_scene_update update = { 0 };
	update.struct_size = sizeof (update);
	update.generation = 42;
	ok (lwe_scene_update_frame (image, &update));
	ok (lwe_scene_render (image, &target));
	glBindFramebuffer (GL_FRAMEBUFFER, fbo);
	unsigned char pixel[4];
	glReadPixels (80, 48, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
	assert (pixel[0] == 224 && pixel[1] == 80 && pixel[2] == 32 && pixel[3] == 255);
	ok (lwe_scene_destroy (&image));
    }
    for (unsigned iteration = 0; iteration < 3; ++iteration) {
	lwe_scene* failed = NULL;
	options.project_directory = string (argv[3]);
	options.assets_directory = string (argv[4]);
	assert (lwe_scene_create (&options, &failed) == LWE_FAILED);
	assert (failed == NULL);
	options.project_directory = string (argv[1]);
	options.assets_directory = string (argv[2]);
	ok (lwe_scene_create (&options, &failed));
	ok (lwe_scene_destroy (&failed));
    }
    options.project_directory = string (argv[7]);
    options.assets_directory = string (argv[4]);
    parallax (&options, &target);
    options.project_directory = string (argv[5]);
    options.assets_directory = string (argv[6]);
    options.initial_time = 10;
    options.unix_time_ms = 1704067200123LL;
    lwe_scene* clock_scene = NULL;
    ok (lwe_scene_create (&options, &clock_scene));
    lwe_scene_update clock_update = { 0 };
    clock_update.struct_size = sizeof (clock_update);
    clock_update.generation = 42;
    clock_update.time = 10;
    clock_update.unix_time_ms = 1704067201123LL;
    ok (lwe_scene_update_frame (clock_scene, &clock_update));
    ok (lwe_scene_render (clock_scene, &target));
    assert (visible_pixels (fbo) == 0);
    clock_update.time = 10.5f;
    ok (lwe_scene_update_frame (clock_scene, &clock_update));
    ok (lwe_scene_render (clock_scene, &target));
    assert (visible_pixels (fbo) == 0);
    clock_update.time = 11;
    ok (lwe_scene_update_frame (clock_scene, &clock_update));
    ok (lwe_scene_render (clock_scene, &target));
    const unsigned glyph_pixels = visible_pixels (fbo);
    assert (glyph_pixels > 0);
    ok (lwe_scene_render (clock_scene, &target));
    assert (visible_pixels (fbo) == glyph_pixels);
    ok (lwe_scene_destroy (&clock_scene));
    options.initial_time = 0;
    options.project_directory = string ("/nonexistent/lwe-scene-test");
    lwe_scene* failed = NULL;
    assert (lwe_scene_create (&options, &failed) != LWE_OK);
    assert (failed == NULL);
    glDeleteFramebuffers (1, &fbo);
    glDeleteTextures (1, &texture);
    glfwDestroyWindow (window);
    // Model the host's last-output removal and a later output reconnection.
    options.project_directory = string (argv[1]);
    options.assets_directory = string (argv[2]);
    for (int cycle = 0; cycle < 2; ++cycle) {
	window = glfwCreateWindow (160, 96, "Reconnected ABI output", NULL, NULL);
	assert (window);
	glfwMakeContextCurrent (window);
	lwe_scene* reconnected = NULL;
	ok (lwe_scene_create (&options, &reconnected));
	lwe_scene_target default_target = { sizeof (default_target), 0, 0 };
	ok (lwe_scene_render (reconnected, &default_target));
	ok (lwe_scene_stop (reconnected));
	ok (lwe_scene_destroy (&reconnected));
	glfwDestroyWindow (window);
    }
    glfwTerminate ();
    return 0;
}
