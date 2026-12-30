# 主机首页标签文件夹图标

状态：implemented，人工验收待完成

沿用 ENV_COLOUR_R1 §7.2。主机首页网格自定义标签分组标题左侧显示与主机树同款、同色的关闭文件夹，标签改色同步更新。列表为扁平虚拟列表，在文件夹列各标签文字前显示同一图标。最近使用、默认分组等非标签标题及卡片、排序、计数不变。

验收时切换网格和列表，核对不同标签的主机、改色、无标签及最近使用。

## 2026-12-30 验证

macOS arm64 隔离配置下，moving_tags_reorders_settings_sidebar_and_host_cards、default_hosts_appear_between_recent_and_tagged_hosts 和 the_hosts_cards_reorder_and_move_between_groups_by_drag 通过。覆盖两种布局的图标元素、刷新标签定义后的颜色、默认分组位置和拖动排序。生产标签仍按原规则强制红色。实机颜色和布局观感未验证。
