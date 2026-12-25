//! 模型元数据：`#[model]` 过程宏生成的静态描述，以及据此推导表结构、schema 与查询的纯函数。
//!
//! 与原 `iPage` 一致，表名与列名只来自这里，业务代码不得硬编码。数据本身以
//! `serde_json::Map` 承载，字段名统一使用 Rust 字段名（如 `name`、`deptId`），
//! 物理列名由 [`FieldDef::column`] 给出。

use serde_json::{Map, Value};

/// 模型权限等级，取值越大权限越高。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPermission(pub i32);

/// 权限等级的常量与判定方法；数值越大权限越高，比较基于整数大小。
impl ModelPermission {
    /// 最低等级，用于字段默认不可见或不可编辑。
    pub const LEAST: Self = Self(i32::MIN);
    /// 继承模型级权限，常用于字段级回退。
    pub const INHERIT: Self = Self(i32::MIN + 1);
    /// 学生档。
    pub const STUDENT: Self = Self(0);
    /// 普通员工档。
    pub const NORMAL: Self = Self(1);
    /// 教师档。
    pub const TEACHER: Self = Self(2);
    /// 管理员档。
    pub const ADMIN: Self = Self(3);
    /// 超级管理员档。
    pub const SUPER_ADMIN: Self = Self(4);
    /// 任何用户都不可达，用于彻底禁止访问。
    pub const FORBIDDEN: Self = Self(i32::MAX);

    /// 返回权限的整数等级。
    pub fn level(self) -> i32 {
        self.0
    }

    /// 给定等级是否满足本权限。
    pub fn granted(self, user_level: i32) -> bool {
        user_level >= self.0
    }
}

/// 字段语义类型，决定是否落库、如何渲染控件与如何参与查询。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    /// 主键列。
    ModelId,
    /// 外键列，表单渲染为下拉框。
    AssociationId,
    /// 关联对象，不落库，查询期 LEFT JOIN 填充。
    AssociationModel,
    /// 聚合列，不落库。
    Aggregation,
    /// 字符串。
    Text,
    /// 数值。
    Number,
    /// 枚举，落库为常量名。
    Enum,
    /// 日期或时间。
    Date,
    /// 布尔。
    Boolean,
    /// 图像，`RustType::Str` 存引用、`RustType::Bytes` 存二进制。
    Image,
}

/// 语义类型到前端 schema 名称与落库判定的映射。
impl FieldType {
    /// 前端 schema 中的类型名，与旧版 Java 枚举名保持一致。
    pub fn name(self) -> &'static str {
        match self {
            FieldType::ModelId => "MODEL_ID",
            FieldType::AssociationId => "ASSOCIATION_ID",
            FieldType::AssociationModel => "ASSOCIATION_MODEL",
            FieldType::Aggregation => "AGGREGATION",
            FieldType::Text => "STRING",
            FieldType::Number => "NUMBER",
            FieldType::Enum => "ENUM",
            FieldType::Date => "DATE",
            FieldType::Boolean => "BOOLEAN",
            FieldType::Image => "IMAGE",
        }
    }

    /// 是否对应表中的一个真实列。
    pub fn is_column(self) -> bool {
        matches!(
            self,
            FieldType::ModelId
                | FieldType::AssociationId
                | FieldType::Text
                | FieldType::Number
                | FieldType::Enum
                | FieldType::Date
                | FieldType::Boolean
                | FieldType::Image
        )
    }
}

/// 值的 Rust 承载类型，决定列类型映射与请求参数/查询结果转换。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RustType {
    /// 文本或字符串值。
    Str,
    /// 32 位整数。
    Int,
    /// 64 位整数。
    Long,
    /// 十进制小数。
    Decimal,
    /// 布尔值。
    Bool,
    /// 仅日期。
    Date,
    /// 日期时间。
    DateTime,
    /// 二进制内容。
    Bytes,
    /// 枚举常量名。
    Enum,
}

/// 查询操作符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorType {
    /// 等值比较。
    Eq,
    /// 不等比较。
    Ne,
    /// 大于。
    Gt,
    /// 小于。
    Lt,
    /// 大于等于。
    Gte,
    /// 小于等于。
    Lte,
    /// 包含匹配。
    Like,
    /// 不包含匹配。
    NotLike,
    /// 前缀匹配。
    StartsWith,
    /// 后缀匹配。
    EndsWith,
    /// 为空判断，不带参数值。
    IsNull,
    /// 非空判断，不带参数值。
    IsNotNull,
    /// 集合包含。
    In,
    /// 集合不包含。
    NotIn,
}

/// 查询操作符的解析、SQL 符号与参数形态判定。
impl OperatorType {
    /// 从请求参数 `op_字段` 解析操作符，兼容旧版枚举名与驼峰写法，未知时按等值处理。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or("").trim().to_ascii_uppercase().as_str() {
            "NE" => OperatorType::Ne,
            "GT" => OperatorType::Gt,
            "LT" => OperatorType::Lt,
            "GTE" | "GE" => OperatorType::Gte,
            "LTE" | "LE" => OperatorType::Lte,
            "LIKE" | "CONTAINS" => OperatorType::Like,
            "NOT_LIKE" | "NOTLIKE" => OperatorType::NotLike,
            "STARTS_WITH" | "STARTSWITH" => OperatorType::StartsWith,
            "ENDS_WITH" | "ENDSWITH" => OperatorType::EndsWith,
            "IS_NULL" | "ISNULL" => OperatorType::IsNull,
            "IS_NOT_NULL" | "ISNOTNULL" => OperatorType::IsNotNull,
            "IN" => OperatorType::In,
            "NOT_IN" | "NOTIN" => OperatorType::NotIn,
            _ => OperatorType::Eq,
        }
    }

    /// 对应 SQL 比较符号；LIKE 系列统一返回 LIKE，具体通配由调用方补全。
    pub fn symbol(self) -> &'static str {
        match self {
            OperatorType::Eq => "=",
            OperatorType::Ne => "<>",
            OperatorType::Gt => ">",
            OperatorType::Lt => "<",
            OperatorType::Gte => ">=",
            OperatorType::Lte => "<=",
            OperatorType::Like | OperatorType::NotLike | OperatorType::StartsWith | OperatorType::EndsWith => "LIKE",
            OperatorType::IsNull => "IS NULL",
            OperatorType::IsNotNull => "IS NOT NULL",
            OperatorType::In => "IN",
            OperatorType::NotIn => "NOT IN",
        }
    }

    /// 是否需要绑定参数；IS NULL 与 IS NOT NULL 不需要值。
    pub fn needs_value(self) -> bool {
        !matches!(self, OperatorType::IsNull | OperatorType::IsNotNull)
    }

    /// 是否需要集合参数，仅 IN / NOT IN 为真。
    pub fn needs_collection(self) -> bool {
        matches!(self, OperatorType::In | OperatorType::NotIn)
    }

    /// 是否文本模糊匹配（需要两侧转小写、值补 `%`）。
    pub fn is_text_match(self) -> bool {
        matches!(self, OperatorType::Like | OperatorType::NotLike | OperatorType::StartsWith | OperatorType::EndsWith)
    }
}

/// 排序方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// 升序。
pub enum SortType {
    /// 降序。
    Asc,
    Desc,
}

/// 聚合函数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// 计数。
pub enum SqlFunction {
    /// 求和。
    Count,
    /// 平均值。
    Sum,
    /// 最大值。
    Avg,
    /// 最小值。
    Max,
    Min,
}

/// 聚合函数到 SQL 关键字的映射。
impl SqlFunction {
    /// 返回可直接拼入查询的聚合函数名。
    pub fn sql_name(self) -> &'static str {
        match self {
            SqlFunction::Count => "COUNT",
            SqlFunction::Sum => "SUM",
            SqlFunction::Avg => "AVG",
            SqlFunction::Max => "MAX",
            SqlFunction::Min => "MIN",
        }
    }
}

/// 字段级校验规则，来自模型声明。
#[derive(Debug, Clone, Copy)]
#[derive(Default)]
pub struct Validator {
    /// 是否必填，对应模型声明中的非空校验。
    pub not_null: bool,
    pub not_null_msg: Option<&'static str>,
    /// 数值或长度下限，未声明时为 0。
    pub min: i32,
    /// 数值或长度上限；`max_length` 仅在大于 0 且小于 `i32::MAX` 时视为有限长度。
    pub max: i32,
    pub length_msg: Option<&'static str>,
    pub pattern: Option<&'static str>,
    pub pattern_msg: Option<&'static str>,
}


/// 单个字段的元数据描述。
#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: &'static str,
    pub column: &'static str,
    pub text: &'static str,
    /// 字段语义类型，决定是否落库、前端控件渲染与查询参与方式。
    pub ty: FieldType,
    /// 字段在表单与列表 schema 中的排序号，按升序输出。
    pub order: i32,
    /// 是否为固定字段；固定字段即使有编辑权限也不可编辑。
    pub fixed: bool,
    /// 是否在 schema 中可见；不可见字段不会下发给前端。
    pub visible: bool,
    /// 查看权限等级，用户等级达到该值且字段可见时才可读取。
    pub look_perm: ModelPermission,
    /// 编辑权限等级，需为落库列且非固定字段才可写入。
    pub edit_perm: ModelPermission,
    /// 对应 Rust 值的承载类型，用于 JSON 反序列化与 SQL 参数绑定。
    pub rust: RustType,
    /// 关联模型 key（`by_model`），仅关联字段。
    pub by_model: Option<&'static str>,
    /// 枚举选项（常量名 → 中文），仅枚举字段。
    pub by_enum: Option<&'static [(&'static str, &'static str)]>,
    /// 聚合函数，仅聚合字段。
    pub function: Option<SqlFunction>,
    /// 聚合时是否借子表外键关联。
    pub use_related_fk: bool,
    /// 字段级非空、范围与正则校验规则。
    pub validator: Validator,
}

/// 字段落库判定与长度、枚举选项的读取辅助。
impl FieldDef {
    /// 该字段是否对应表中真实列；关联对象与聚合字段不落库。
    pub fn is_column(&self) -> bool {
        self.ty.is_column()
    }

    /// 声明的有限长度（`max`），未声明返回 0。
    pub fn max_length(&self) -> i32 {
        if self.validator.max > 0 && self.validator.max < i32::MAX {
            self.validator.max
        } else {
            0
        }
    }

    /// 枚举选项，非枚举字段返回 `None`。
    pub fn enum_options(&self) -> Option<&'static [(&'static str, &'static str)]> {
        self.by_enum
    }
}

/// 模型元数据，宏生成，全局唯一。
#[derive(Debug, Clone)]
pub struct ModelMeta {
    pub key: &'static str,
    pub name: &'static str,
    pub table: &'static str,
    pub icon: &'static str,
    pub display: &'static str,
    /// 模型级查看权限等级，用户等级不足时需持有 `model:{key}:view` 权限。
    pub look: ModelPermission,
    /// 模型级编辑权限等级，用户等级不足时需持有 `model:{key}:edit` 权限。
    pub edit: ModelPermission,
    /// 模型级删除权限等级，用户等级不足时需持有 `model:{key}:delete` 权限。
    pub delete: ModelPermission,
    pub view_key: Option<&'static str>,
    pub edit_key: Option<&'static str>,
    pub delete_key: Option<&'static str>,
    pub fields: &'static [FieldDef],
}

/// 一个模型类型：过程宏为标注 `#[model]` 的结构体实现它。
pub trait Model {
    /// 返回过程宏生成的静态元数据；模型未标注 #[model] 时由宏报错。
    fn meta() -> &'static ModelMeta;

    /// 模型唯一键，默认取自元数据。
    fn key() -> &'static str {
        Self::meta().key
    }
}

/// 按字段名或列名查找字段定义并推导主键、显示标题与菜单分组。
impl ModelMeta {
    /// 按 Rust 字段名查找，区分大小写。
    pub fn field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// 按物理列名查找，用于 SQL 结果行映射。
    pub fn field_by_column(&self, column: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.column == column)
    }

    /// 按字段名或列名解析。
    pub fn resolve(&self, name_or_column: &str) -> Option<&FieldDef> {
        self.field(name_or_column)
            .or_else(|| self.field_by_column(name_or_column))
    }

    /// 全部真实列字段。
    pub fn column_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.is_column()).collect()
    }

    /// 聚合字段。
    pub fn aggregate_fields(&self) -> Vec<&FieldDef> {
        self.fields
            .iter()
            .filter(|f| f.ty == FieldType::Aggregation)
            .collect()
    }

    /// 取主键字段定义；元数据异常时返回兜底描述，避免服务中断。
    pub fn id_field(&self) -> &FieldDef {
        /// 模型声明缺少主键字段时的兜底描述，避免异常元数据导致服务中断。
        static FALLBACK: FieldDef = FieldDef {
            name: "id",
            column: "id",
            text: "主键",
            ty: FieldType::ModelId,
            order: 0,
            fixed: true,
            visible: false,
            look_perm: ModelPermission::LEAST,
            edit_perm: ModelPermission::FORBIDDEN,
            rust: RustType::Str,
            by_model: None,
            by_enum: None,
            function: None,
            use_related_fk: false,
            validator: Validator {
                not_null: false,
                not_null_msg: None,
                min: 0,
                max: 0,
                length_msg: None,
                pattern: None,
                pattern_msg: None,
            },
        };
        self.fields
            .iter()
            .find(|f| f.ty == FieldType::ModelId)
            .unwrap_or(&FALLBACK)
    }

    /// 取主键的物理列名，供拼装 SQL 使用。
    pub fn id_column(&self) -> &'static str {
        self.id_field().column
    }

    /// 从行数据取主键文本。
    pub fn id_value(&self, row: &Map<String, Value>) -> Option<String> {
        let id = self.id_field().name;
        row.get(id)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| row.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()))
    }

    /// 按显示模板渲染行标题，模板形如 `${name}`。
    pub fn display(&self, row: &Map<String, Value>) -> String {
        let template = if self.display.is_empty() { "${name}" } else { self.display };
        let mut out = String::new();
        let mut rest = template;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            match after.find('}') {
                Some(end) => {
                    let field = &after[..end];
                    let value = row
                        .get(field)
                        .map(|v| match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .unwrap_or_default();
                    out.push_str(&value);
                    rest = &after[end + 1..];
                }
                None => {
                    out.push_str(&rest[start..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        if out.trim().is_empty() {
            self.id_value(row).unwrap_or_default()
        } else {
            out
        }
    }

    /// 菜单分组，由表名前缀推导。
    pub fn group_of(table: &str) -> &'static str {
        if table.starts_with("ai_") {
            "智能助手"
        } else if table.starts_with("sys_") {
            "系统管理"
        } else {
            "业务数据"
        }
    }
}
