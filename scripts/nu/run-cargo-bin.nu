def --wrapped main [repo_root: path, bin: string, ...run_opts: string] {
    let validation_settings = ($repo_root | path join 'config' 'vulkan' 'khronos_validation_settings.txt')
    let packages = {
        'truvis-app': 'truvis-app',
        'triangle': 'triangle-app',
        'shader-toy': 'shader-toy-app',
        'rt-cornell': 'cornell-app'
    }
    let package = ($packages | get $bin)
    let uses_truvis_renderer = ($bin in ['truvis-app', 'rt-cornell'])
    let enable_imgui = ($run_opts | any {|opt| $opt == 'imgui' })
    let enable_validation = not ($run_opts | any {|opt| $opt == 'no-validation' })
    # `tracy` 是 just 运行入口的伪选项：只切换 Cargo feature，不传给 App。
    let enable_tracy = ($run_opts | any {|opt| $opt == 'tracy' })
    let app_args = ($run_opts | where {|opt| $opt != 'imgui' and $opt != 'no-validation' and $opt != 'tracy' })
    let cargo_feature_args = (if $enable_tracy { ['--features', 'tracy'] } else { [] })

    cd $repo_root
    if $uses_truvis_renderer {
        $env.TRUVIS_STREAMLINE_IMGUI = if $enable_imgui { '1' } else { '0' }
    }
    if $enable_validation {
        $env.VK_LOADER_LAYERS_ENABLE = 'VK_LAYER_KHRONOS_validation'
        $env.VK_LAYER_SETTINGS_PATH = $validation_settings
    }
    cargo run --package $package --bin $bin ...$cargo_feature_args -- ...$app_args
}
