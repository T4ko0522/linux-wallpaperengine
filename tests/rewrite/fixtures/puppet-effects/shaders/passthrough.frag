uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;

void main() {
#if MIRROR
    vec2 uv = vec2(1.0 - v_TexCoord.x, v_TexCoord.y);
#else
    vec2 uv = v_TexCoord;
#endif
    gl_FragColor = texSample2D(g_Texture0, uv);
}
