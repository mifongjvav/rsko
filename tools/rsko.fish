# Fish completions for rsko.
# Install: ln -s /path/to/rsko/tools/rsko.fish ~/.config/fish/completions/rsko.fish
# Or copy to /usr/share/fish/vendor_completions.d/rsko.fish

complete -c rsko -f

complete -c rsko -s h -l help -d '显示帮助'
complete -c rsko -s V -l version -d '显示版本'
complete -c rsko -l config -r -f -a '(__fish_complete_path (commandline -ct))' -d '指定 TOML 配置文件'
complete -c rsko -s C -l working-directory -r -f -a '(__fish_complete_directories (commandline -ct))' -d '指定 shell 的工作目录'
complete -c rsko -s e -l command -r -d '以指定命令代替默认 shell（后续参数传给命令）'
complete -c rsko -l server -d '以常驻服务端前台运行（Unix）'
complete -c rsko -l socket -r -f -a '(__fish_complete_path (commandline -ct))' -d '覆盖服务端/客户端 Unix socket 路径'
