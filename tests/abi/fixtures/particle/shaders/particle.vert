attribute vec3 a_Position;
attribute vec4 a_TexCoordVec4;
uniform mat4 g_ModelViewProjectionMatrix;
void main() {
 vec2 corner = (a_TexCoordVec4.xy - vec2(0.5)) * a_TexCoordVec4.w;
 float angle = a_TexCoordVec4.z;
 mat2 rotation = mat2(cos(angle), sin(angle), -sin(angle), cos(angle));
 vec3 position = a_Position + vec3(rotation * corner, 0.0);
 gl_Position = g_ModelViewProjectionMatrix * vec4(position, 1.0);
}
