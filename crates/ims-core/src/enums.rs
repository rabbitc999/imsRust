//! 业务枚举的显示选项表。
//!
//! 宏展开的 `by_enum = <Name>` 直接引用 `crate::enums::<Name>::OPTIONS`，
//! 因此这里的常量名、中文标签与顺序必须与 Java `@ModelEnum` 声明完全一致；
//! 常量名即落库值，标签即前端下拉框显示文本。

// ---- 资产分类 ----

/// 资产分类选项。
pub struct AssetCategory;

/// 资产分类的显示选项入口，供 `by_enum = AssetCategory` 编译期展开。
impl AssetCategory {
    /// 分类常量名 → 中文标签，顺序对齐 Java `AssetCategory`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("DEVICE", "电子设备"),
        ("FURNITURE", "办公家具"),
        ("SOFTWARE", "软件许可"),
        ("VEHICLE", "车辆"),
        ("OTHER", "其它"),
    ];
}

// ---- 资产状态 ----

/// 资产状态选项。
pub struct AssetStatus;

/// 资产状态的显示选项入口，供 `by_enum = AssetStatus` 编译期展开。
impl AssetStatus {
    /// 状态常量名 → 中文标签，顺序对齐 Java `AssetStatus`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("IDLE", "闲置"),
        ("IN_USE", "使用中"),
        ("REPAIR", "维修中"),
        ("SCRAPPED", "已报废"),
    ];
}

// ---- 数据范围 ----

/// 角色的数据范围选项。
///
/// 模型层权限决定「能不能进这张表」，数据范围决定「进来后能看见哪些行」。
pub struct DataScope;

/// 数据范围的显示选项入口，供 `by_enum = DataScope` 编译期展开。
impl DataScope {
    /// 范围常量名 → 中文标签，顺序对齐 Java `DataScope`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("ALL", "全部数据"),
        ("DEPT", "本部门"),
        ("SELF", "仅本人"),
    ];
}

// ---- 通用启用状态 ----

/// 通用启用状态选项。
pub struct RecordStatus;

/// 通用启用状态的显示选项入口，供 `by_enum = RecordStatus` 编译期展开。
impl RecordStatus {
    /// 状态常量名 → 中文标签，顺序对齐 Java `RecordStatus`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("ENABLED", "启用"),
        ("DISABLED", "停用"),
    ];
}

// ---- 工单优先级 ----

/// 工单优先级选项。
pub struct TicketPriority;

/// 工单优先级的显示选项入口，供 `by_enum = TicketPriority` 编译期展开。
impl TicketPriority {
    /// 优先级常量名 → 中文标签，顺序对齐 Java `TicketPriority`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("LOW", "低"),
        ("NORMAL", "普通"),
        ("HIGH", "高"),
        ("URGENT", "紧急"),
    ];
}

// ---- 工单状态 ----

/// 工单状态选项。
pub struct TicketStatus;

/// 工单状态的显示选项入口，供 `by_enum = TicketStatus` 编译期展开。
impl TicketStatus {
    /// 状态常量名 → 中文标签，顺序对齐 Java `TicketStatus`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("OPEN", "待处理"),
        ("PROCESSING", "处理中"),
        ("RESOLVED", "已解决"),
        ("CLOSED", "已关闭"),
    ];
}

// ---- 工单类型 ----

/// 工单类型选项。
pub struct TicketType;

/// 工单类型的显示选项入口，供 `by_enum = TicketType` 编译期展开。
impl TicketType {
    /// 类型常量名 → 中文标签，顺序对齐 Java `TicketType`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("INCIDENT", "故障"),
        ("REQUEST", "服务请求"),
        ("CHANGE", "变更"),
    ];
}

// ---- 工具权限档位 ----

/// 累积式 AI 工具权限档位。
///
/// Java 侧未标注 `@ModelEnum`，选项文本取自 `ToolAccess.label()`；
/// 档位按声明顺序递增，业务角色、数据范围和文件写入授权仍需独立通过。
pub struct ToolAccess;

/// 累积式工具权限档位的显示选项入口，供 `by_enum = ToolAccess` 编译期展开。
impl ToolAccess {
    /// 档位常量名 → 中文标签，顺序对齐 Java `ToolAccess`。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("READ_ONLY", "仅读取"),
        ("ADD", "可添加"),
        ("ADD_EDIT", "可添加编辑"),
        ("FULL", "所有权限"),
    ];
}
