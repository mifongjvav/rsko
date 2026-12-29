# Fish completions for rsko-cli.
# Install: ln -s /path/to/rsko/tools/rsko-cli.fish ~/.config/fish/completions/rsko-cli.fish

# True when the previous token is an option that takes a value; used to avoid
# showing positional path completions while filling an option argument.
function __rsko_cli_expects_option_arg
    set -l tokens (commandline -opc)
    if test (count $tokens) -lt 1
        return 1
    end
    contains -- $tokens[-1] --width --height --scale --id --cols --rows --mode --delete
end

function __rsko_cli_can_complete_files
    not __rsko_cli_expects_option_arg
end

complete -c rsko-cli -f

# Global options.
complete -c rsko-cli -s h -l help -d '显示帮助'
complete -c rsko-cli -s V -l version -d '显示版本'

# Subcommands.
complete -c rsko-cli -n '__fish_use_subcommand' -a image -d '用 Sixel 在终端显示图片'
complete -c rsko-cli -n '__fish_use_subcommand' -a shader -d '设置/删除/清空终端 GLSL 着色器'
complete -c rsko-cli -n '__fish_use_subcommand' -a ansi-test -d '运行 ANSI/SGR/真彩色/同步输出测试'
complete -c rsko-cli -n '__fish_use_subcommand' -a wm -d '开关嵌套 Wayland 合成器插件'

# image
complete -c rsko-cli -n '__fish_seen_subcommand_from image img sixel' -l width -x -d '目标宽度（像素，保持比例）'
complete -c rsko-cli -n '__fish_seen_subcommand_from image img sixel' -l height -x -d '目标高度（像素；与 --width 同用时作为 fit 框）'
complete -c rsko-cli -n '__fish_seen_subcommand_from image img sixel' -l scale -x -d '缩放比例（1.0 为原始大小）'
complete -c rsko-cli -n '__fish_seen_subcommand_from image img sixel' -l no-dither -d '禁用 Floyd–Steinberg 抖动'
complete -c rsko-cli -n '__fish_seen_subcommand_from image img sixel; and __rsko_cli_can_complete_files' -a '(__fish_complete_path)' -d '图片文件'

# shader
complete -c rsko-cli -n '__fish_seen_subcommand_from shader glsl' -l id -x -d '着色器矩形 ID（0 自动分配）'
complete -c rsko-cli -n '__fish_seen_subcommand_from shader glsl' -l cols -x -d '矩形宽度（单元格列数，默认 40）'
complete -c rsko-cli -n '__fish_seen_subcommand_from shader glsl' -l rows -x -d '矩形高度（单元格行数，默认 15）'
complete -c rsko-cli -n '__fish_seen_subcommand_from shader glsl' -l mode -x -a 'auto full shadertoy' -d '着色器模式：auto / full / shadertoy'
complete -c rsko-cli -n '__fish_seen_subcommand_from shader glsl' -l delete -x -d '删除指定 ID 的着色器'
complete -c rsko-cli -n '__fish_seen_subcommand_from shader glsl' -l clear -d '清空全部着色器'
complete -c rsko-cli -n '__fish_seen_subcommand_from shader glsl; and __rsko_cli_can_complete_files' -a '(__fish_complete_path)' -d 'GLSL 源文件'

# ansi-test
complete -c rsko-cli -n '__fish_seen_subcommand_from ansi-test' -l no-animation -d '跳过休眠与 2 秒同步输出动画'

# wm
complete -c rsko-cli -n '__fish_seen_subcommand_from wm' -a on -d '启用嵌套 Wayland 合成器'
complete -c rsko-cli -n '__fish_seen_subcommand_from wm' -a off -d '恢复使用宿主 Wayland 合成器'
complete -c rsko-cli -n '__fish_seen_subcommand_from wm' -a toggle -d '切换嵌套 Wayland 合成器'
