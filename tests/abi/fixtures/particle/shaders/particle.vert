attribute vec3 a_Position;
attribute vec4 a_TexCoordVec4;
uniform mat4 g_ModelViewProjectionMatrix;
void main() {
 vec3 position = a_Position + vec3((a_TexCoordVec4.xy - vec2(0.5)) * a_TexCoordVec4.w, 0.0);
 gl_Position = g_ModelViewProjectionMatrix * vec4(position, 1.0);
}
