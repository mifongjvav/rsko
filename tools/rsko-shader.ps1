<#
.SYNOPSIS
Send a custom GLSL shader to rsko using its DCS protocol.

.DESCRIPTION
PowerShell equivalent of rsko-shader.py. Works in Windows PowerShell 5.1 and
PowerShell 7+, without requiring Python.

Protocol: ESC P + s <header>\n<GLSL source> ESC \
Header keys: cmd=set|delete|clear, id=<uint>, cols=<uint>, rows=<uint>,
             mode=auto|full|shadertoy.

Modes:
  auto (default)  Shadertoy style if the source defines mainImage() and no
                  main(); otherwise full GLSL 450 fragment shader.
  shadertoy       void mainImage(out vec4 fragColor, in vec2 fragCoord)
                  Uniforms: iResolution (vec3), iTime (float), iFrame (int).
  full            Full GLSL 450 fragment shader with its own void main()
                  and/or selection of gl_FragColor / gl_FragDepth / legacy
                  texture2D(). Default-block uniforms named u_time, time,
                  u_frame, frame, u_resolution, resolution, u_mouse etc. are
                  populated automatically; other uniforms, SSBOs, samplers,
                  textures and storage images are bound to harmless defaults.

.EXAMPLE
.\tools\rsko-shader.ps1 examples\plasma.glsl -Id 1 -Cols 50 -Rows 20

.EXAMPLE
.\tools\rsko-shader.ps1 examples\full.glsl -Id 2 -Mode full -Cols 50 -Rows 20

.EXAMPLE
.\tools\rsko-shader.ps1 -Delete 1

.EXAMPLE
.\tools\rsko-shader.ps1 -Clear
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$Shader,

    [int]$Id = 0,
    [int]$Cols = 40,
    [int]$Rows = 15,

    [ValidateSet('auto', 'full', 'shadertoy')]
    [string]$Mode = 'auto',

    [int]$Delete,

    [switch]$Clear
)

$ErrorActionPreference = 'Stop'

if ($Clear) {
    $payload = "cmd=clear`n"
}
elseif ($PSBoundParameters.ContainsKey('Delete')) {
    $payload = "cmd=delete id=$Delete`n"
}
else {
    if ($Shader) {
        $resolved = (Resolve-Path -LiteralPath $Shader).ProviderPath
        $src = [System.IO.File]::ReadAllText($resolved, [System.Text.Encoding]::UTF8)
    }
    else {
        $stdin = [Console]::OpenStandardInput()
        $reader = New-Object System.IO.StreamReader($stdin, [System.Text.Encoding]::UTF8)
        try {
            $src = $reader.ReadToEnd()
        }
        finally {
            $reader.Dispose()
        }
    }

    $header = "cmd=set id=$Id cols=$Cols rows=$Rows"
    if ($Mode -ne 'auto') {
        $header += " mode=$Mode"
    }
    $payload = $header + "`n" + $src
}

$esc = [string][char]27
$sequence = $esc + "P+s" + $payload + $esc + "\"
$bytes = [System.Text.Encoding]::UTF8.GetBytes($sequence)

$out = [Console]::OpenStandardOutput()
try {
    $out.Write($bytes, 0, $bytes.Length)
    $out.Flush()
}
finally {
    $out.Dispose()
}
