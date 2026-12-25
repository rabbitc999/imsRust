//! 登录用户权限快照：每次请求从库重建，令牌只保存主键与版本。

use ims_common::meta::ModelPermission;
use serde::Serialize;
use std::collections::BTreeSet;

/// 数据范围三档；声明顺序即权限宽窄顺序，派生比较保证合并时取最宽档。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum DataScope {
    /// 本人创建的数据。
    SELF,
    /// 本部门数据。
    DEPT,
    /// 全部数据。
    ALL,
}

/// 数据范围的解析与常量名输出，未知值按最窄档处理。
impl DataScope {
    /// 从库里的常量名解析，未知值按最窄的 `SELF` 处理（默认拒绝）。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some("ALL") => DataScope::ALL,
            Some("DEPT") => DataScope::DEPT,
            _ => DataScope::SELF,
        }
    }

    /// 常量名。
    pub fn as_str(self) -> &'static str {
        match self {
            DataScope::ALL => "ALL",
            DataScope::DEPT => "DEPT",
            DataScope::SELF => "SELF",
        }
    }
}

/// 当前登录用户，序列化形态与 `/api/auth/me` 及登录响应一致。
#[derive(Debug, Clone, Serialize)]
pub struct LoginUser {
    /// 用户主键，序列化键为 `id`。
    pub id: String,
    /// 登录账号。
    pub username: String,
    /// 显示姓名。
    pub name: String,
    /// 头像地址；为空时不出现在响应中。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// 角色等级，取当前用户所有角色中的最大值；0 表示无角色。
    pub level: i32,
    /// 权限点集合，由所有角色关联的权限合并而成。
    pub permissions: BTreeSet<String>,
    /// 数据范围，序列化键为 `dataScope`，取所有角色中的最宽档。
    #[serde(rename = "dataScope")]
    pub data_scope: DataScope,
    /// 所属部门主键，序列化键为 `deptId`；为空时不出现在响应中。
    #[serde(rename = "deptId", skip_serializing_if = "Option::is_none")]
    pub dept_id: Option<String>,
    /// 是否达到管理员等级，序列化键为 `isAdmin`。
    #[serde(rename = "isAdmin")]
    pub is_admin: bool,
    /// 令牌失效版本，仅用于认证比对，不序列化。
    #[serde(skip)]
    pub token_version: i64,
}

/// 管理端登录用户的权限判定。
impl LoginUser {
    /// 是否拥有权限点；超级管理员恒为真，避免把自己锁死。
    pub fn has(&self, code: &str) -> bool {
        self.level >= ModelPermission::SUPER_ADMIN.level() || self.permissions.contains(code)
    }

    /// 是否达到模型等级；`FORBIDDEN` 对任何人都不可达。
    pub fn reaches(&self, required: ModelPermission) -> bool {
        required.level() != i32::MAX && self.level >= required.level()
    }

    /// 是否管理员（等级达到 `ADMIN`）。
    pub fn is_admin_level(&self) -> bool {
        self.level >= ModelPermission::ADMIN.level()
    }
}

/// 用户侧登录身份：每次请求从库重建，令牌只提供主键、侧别与失效版本。
#[derive(Debug, Clone, Serialize)]
pub struct PortalUser {
    /// 用户侧账号主键。
    pub id: String,
    /// 登录账号，学生默认为学号。
    pub account: String,
    /// 显示姓名。
    pub name: String,
    /// 性别文案。
    pub gender: String,
    /// 届别编号；无届别时不出现在响应中。
    #[serde(rename = "cohort", skip_serializing_if = "Option::is_none")]
    pub cohort: Option<i32>,
    /// 账号状态，由认证服务按入口校验是否允许登录。
    pub status: String,
    /// 入口编号，取 `teacher` 或 `student`，用于侧别与归属隔离。
    pub portal: String,
    /// 当前入口的权限点集合，按入口配置从服务端重建。
    pub permissions: BTreeSet<String>,
    /// 令牌失效版本，仅用于认证比对，不序列化。
    #[serde(skip)]
    pub token_version: i64,
    /// 业务档案主键（学生表或教师表），服务端注入归属时使用。
    #[serde(skip)]
    pub profile_id: String,
    /// 所属院系编号，服务端按院系隔离统计与审核视图。
    #[serde(skip)]
    pub department_id: String,
}

/// 用户侧登录身份的权限判定。
impl PortalUser {
    /// 是否拥有侧内权限点。
    pub fn has(&self, code: &str) -> bool {
        self.permissions.contains(code)
    }
}
