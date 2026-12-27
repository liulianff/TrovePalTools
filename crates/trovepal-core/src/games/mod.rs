//! 游戏侧资源与环境：目录探测、语言/字体、tfa/binfab 读写、启动与自检。

pub mod game;
pub mod game_binfab;
pub mod game_font;
pub mod game_legacy;
pub mod game_tfa;
pub mod game_ttfname;
pub mod gamedir;
pub mod launch;
pub mod launch_diag;
pub mod target_write_lock;
