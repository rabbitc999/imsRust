//! 支付业务模型。
//!
//! 收费项目、订单、交易流水与退款记录只由支付服务与专用接口读写，
//! 四张表全部关闭通用增删改查入口，避免绕过服务端金额计算与归属校验。
//! 表名、列名与校验规则以编译期生成的 `ModelMeta` 为唯一真相源。

use ims_common::meta::{FieldDef, FieldType, ModelMeta, ModelPermission, RustType, Validator};
use ims_macros::model;

// ---- 收费项目 ----

/// 收费项目，金额一律以最小货币单位「分」保存，禁止浮点。
#[model(
    name = "收费项目",
    table = "pay_product",
    icon = "fa-credit-card",
    text = "${name}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct PayProduct {
    /// 主键。
    #[field(column = "product_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1, look = false)]
    pub id: String,
    /// 收费编码，供服务端按编码定位项目，客户端只能传编码。
    #[field(
        column = "product_code",
        kind = STRING,
        text = "收费编码",
        order = 2,
        look = false,
        not_null,
        not_null_msg = "收费编码不能为空",
        max = 64,
        length_msg = "收费编码最长 64 个字符"
    )]
    pub code: String,
    /// 收费项目名称。
    #[field(
        column = "product_name",
        kind = STRING,
        text = "收费项目",
        order = 3,
        look = false,
        not_null,
        not_null_msg = "收费项目名称不能为空",
        max = 128,
        length_msg = "收费项目名称最长 128 个字符"
    )]
    pub name: String,
    /// 应付金额（分），由服务端从本表读取。
    #[field(
        column = "amount_cents",
        kind = NUMBER,
        rust = LONG,
        text = "金额（分）",
        order = 4,
        look = false,
        not_null,
        min = 0,
        max = 100000000,
        length_msg = "金额超出允许范围"
    )]
    pub amountCents: i64,
    /// 免费额度次数，超过后按本项目收费。
    #[field(column = "free_quota", kind = NUMBER, rust = INT, text = "免费额度", order = 5, look = false, not_null, min = 0, max = 100000)]
    pub freeQuota: i32,
    /// 支付成功后的业务联动类型。
    #[field(
        column = "biz_type",
        kind = STRING,
        text = "业务类型",
        order = 6,
        look = false,
        not_null,
        not_null_msg = "业务类型不能为空",
        max = 64
    )]
    pub bizType: String,
    /// 是否允许下单。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL, text = "是否启用", order = 7, look = false, not_null)]
    pub enabled: bool,
    /// 展示顺序。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序号", order = 8, look = false, not_null, min = 0, max = 100000)]
    pub sortNo: i32,
}

// ---- 支付订单 ----

/// 支付订单，归属字段一律由服务端从当前登录身份注入。
#[model(
    name = "支付订单",
    table = "pay_order",
    icon = "fa-file-invoice-dollar",
    text = "${orderNo}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct PayOrder {
    /// 主键。
    #[field(column = "order_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1, look = false)]
    pub id: String,
    /// 商户订单号，服务端生成并用于回调核对。
    #[field(
        column = "order_no",
        kind = STRING,
        text = "订单号",
        order = 2,
        look = false,
        not_null,
        not_null_msg = "订单号不能为空",
        max = 64
    )]
    pub orderNo: String,
    /// 入口编号，与学生端或教师端身份绑定。
    #[field(column = "portal_code", kind = STRING, text = "入口编号", order = 3, look = false, not_null, max = 32)]
    pub portal: String,
    /// 用户侧账号主键。
    #[field(column = "user_id", kind = STRING, text = "用户编号", order = 4, look = false, not_null, max = 255)]
    pub userId: String,
    /// 业务档案主键（学生或教师档案）。
    #[field(column = "profile_id", kind = STRING, text = "档案编号", order = 5, look = false, not_null, max = 255)]
    pub profileId: String,
    /// 收费项目主键。
    #[field(column = "product_id", kind = STRING, text = "收费项目编号", order = 6, look = false, not_null, max = 255)]
    pub productId: String,
    /// 关联业务记录编号，用于支付成功后发放权益。
    #[field(column = "biz_ref_id", kind = STRING, text = "业务关联编号", order = 7, look = false, not_null, max = 255)]
    pub bizRefId: String,
    /// 应付金额（分）。
    #[field(column = "amount_cents", kind = NUMBER, rust = LONG, text = "应付金额（分）", order = 8, look = false, not_null, min = 0, max = 100000000)]
    pub amountCents: i64,
    /// 币种，固定为人民币。
    #[field(column = "currency", kind = STRING, text = "币种", order = 9, look = false, not_null, max = 8)]
    pub currency: String,
    /// 订单状态：PENDING / PAID / FAILED / CANCELLED / EXPIRED。
    #[field(column = "order_status", kind = STRING, text = "订单状态", order = 10, look = false, not_null, max = 32)]
    pub status: String,
    /// 支付通道：MOCK / WECHAT / ALIPAY。
    #[field(column = "pay_channel", kind = STRING, text = "支付通道", order = 11, look = false, not_null, max = 32)]
    pub channel: String,
    /// 订单过期时间。
    #[field(column = "expire_at", kind = DATE, rust = DATETIME, text = "过期时间", order = 12, look = false)]
    pub expireAt: chrono::NaiveDateTime,
    /// 支付完成时间。
    #[field(column = "paid_at", kind = DATE, rust = DATETIME, text = "支付时间", order = 13, look = false)]
    pub paidAt: chrono::NaiveDateTime,
}

// ---- 支付流水 ----

/// 支付流水，模拟支付凭证与真实渠道交易共用此表，以通道字段和备注明确区分。
#[model(
    name = "支付流水",
    table = "pay_transaction",
    icon = "fa-exchange-alt",
    text = "${tradeNo}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct PayTransaction {
    /// 主键。
    #[field(column = "transaction_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1, look = false)]
    pub id: String,
    /// 所属订单主键。
    #[field(column = "order_id", kind = STRING, text = "订单编号", order = 2, look = false, not_null, max = 255)]
    pub orderId: String,
    /// 支付通道：MOCK / WECHAT / ALIPAY。
    #[field(column = "channel_code", kind = STRING, text = "通道", order = 3, look = false, not_null, max = 32)]
    pub channel: String,
    /// 通道交易号或模拟交易号。
    #[field(column = "trade_no", kind = STRING, text = "交易号", order = 4, look = false, not_null, max = 128)]
    pub tradeNo: String,
    /// 流水金额（分）。
    #[field(column = "amount_cents", kind = NUMBER, rust = LONG, text = "金额（分）", order = 5, look = false, not_null, min = 0, max = 100000000)]
    pub amountCents: i64,
    /// 流水状态：PENDING / SUCCESS / FAILED。
    #[field(column = "tx_status", kind = STRING, text = "流水状态", order = 6, look = false, not_null, max = 32)]
    pub status: String,
    /// 幂等键；模拟模式下承载一次性支付凭证。
    #[field(column = "idempotency_key", kind = STRING, text = "幂等标识", order = 7, look = false, not_null, max = 255)]
    pub idempotencyKey: String,
    /// 脱敏后的核对说明，不保存密钥与凭据。
    #[field(column = "raw_note", kind = STRING, text = "核对说明", order = 8, look = false, max = 255)]
    pub rawNote: String,
    /// 创建时间。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "创建时间", order = 9, look = false)]
    pub createdAt: chrono::NaiveDateTime,
}

// ---- 退款记录 ----

/// 退款记录，保留退款原因与处理结果供管理端核查。
#[model(
    name = "退款记录",
    table = "pay_refund",
    icon = "fa-undo",
    text = "${reason}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct PayRefund {
    /// 主键。
    #[field(column = "refund_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1, look = false)]
    pub id: String,
    /// 所属订单主键。
    #[field(column = "order_id", kind = STRING, text = "订单编号", order = 2, look = false, not_null, max = 255)]
    pub orderId: String,
    /// 退款金额（分）。
    #[field(column = "amount_cents", kind = NUMBER, rust = LONG, text = "退款金额（分）", order = 3, look = false, not_null, min = 0, max = 100000000)]
    pub amountCents: i64,
    /// 退款原因。
    #[field(column = "reason", kind = STRING, text = "退款原因", order = 4, look = false, not_null, max = 255)]
    pub reason: String,
    /// 退款状态：PENDING / SUCCESS / FAILED。
    #[field(column = "refund_status", kind = STRING, text = "退款状态", order = 5, look = false, not_null, max = 32)]
    pub status: String,
    /// 创建时间。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "创建时间", order = 6, look = false)]
    pub createdAt: chrono::NaiveDateTime,
}

// ---- 注册清单 ----

// ---- 静态元数据目录 ----

/// 构造内部模型的字段描述，全部字段不可见且禁止通用读写。
#[allow(clippy::too_many_arguments)]
const fn internal_field(
    name: &'static str,
    column: &'static str,
    text: &'static str,
    ty: FieldType,
    rust: RustType,
    order: i32,
    not_null: bool,
    min: i32,
    max: i32,
) -> FieldDef {
    FieldDef {
        name,
        column,
        text,
        ty,
        order,
        fixed: false,
        visible: false,
        look_perm: ModelPermission::FORBIDDEN,
        edit_perm: ModelPermission::FORBIDDEN,
        rust,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: Validator {
            not_null,
            not_null_msg: None,
            min,
            max,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        },
    }
}

/// `payProduct` 的手写静态元数据，金额上限与免费额度等校验与 `#[model]` 声明保持一致。
static PAY_PRODUCT_META: ModelMeta = ModelMeta {
    key: "payProduct",
    name: "收费项目",
    table: "pay_product",
    icon: "fa-credit-card",
    display: "${name}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "product_id", "ID", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("code", "product_code", "收费编码", FieldType::Text, RustType::Str, 2, true, 0, 64),
        internal_field("name", "product_name", "收费项目", FieldType::Text, RustType::Str, 3, true, 0, 128),
        internal_field("amountCents", "amount_cents", "金额（分）", FieldType::Number, RustType::Long, 4, true, 0, 100000000),
        internal_field("freeQuota", "free_quota", "免费额度", FieldType::Number, RustType::Int, 5, true, 0, 100000),
        internal_field("bizType", "biz_type", "业务类型", FieldType::Text, RustType::Str, 6, true, 0, 64),
        internal_field("enabled", "enabled", "是否启用", FieldType::Boolean, RustType::Bool, 7, true, 0, 0),
        internal_field("sortNo", "sort_no", "排序号", FieldType::Number, RustType::Int, 8, true, 0, 100000),
    ],
};

/// `payOrder` 的手写静态元数据，订单归属与金额字段均不可经通用接口读写。
static PAY_ORDER_META: ModelMeta = ModelMeta {
    key: "payOrder",
    name: "支付订单",
    table: "pay_order",
    icon: "fa-file-invoice-dollar",
    display: "${orderNo}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "order_id", "ID", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("orderNo", "order_no", "订单号", FieldType::Text, RustType::Str, 2, true, 0, 64),
        internal_field("portal", "portal_code", "入口编号", FieldType::Text, RustType::Str, 3, true, 0, 32),
        internal_field("userId", "user_id", "用户编号", FieldType::Text, RustType::Str, 4, true, 0, 255),
        internal_field("profileId", "profile_id", "档案编号", FieldType::Text, RustType::Str, 5, true, 0, 255),
        internal_field("productId", "product_id", "收费项目编号", FieldType::Text, RustType::Str, 6, true, 0, 255),
        internal_field("bizRefId", "biz_ref_id", "业务关联编号", FieldType::Text, RustType::Str, 7, true, 0, 255),
        internal_field("amountCents", "amount_cents", "应付金额（分）", FieldType::Number, RustType::Long, 8, true, 0, 100000000),
        internal_field("currency", "currency", "币种", FieldType::Text, RustType::Str, 9, true, 0, 8),
        internal_field("status", "order_status", "订单状态", FieldType::Text, RustType::Str, 10, true, 0, 32),
        internal_field("channel", "pay_channel", "支付通道", FieldType::Text, RustType::Str, 11, true, 0, 32),
        internal_field("expireAt", "expire_at", "过期时间", FieldType::Date, RustType::DateTime, 12, false, 0, 0),
        internal_field("paidAt", "paid_at", "支付时间", FieldType::Date, RustType::DateTime, 13, false, 0, 0),
    ],
};

/// `payTransaction` 的手写静态元数据，幂等键必填且核对说明不得保存密钥凭据。
static PAY_TRANSACTION_META: ModelMeta = ModelMeta {
    key: "payTransaction",
    name: "支付流水",
    table: "pay_transaction",
    icon: "fa-exchange-alt",
    display: "${tradeNo}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "transaction_id", "ID", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("orderId", "order_id", "订单编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("channel", "channel_code", "通道", FieldType::Text, RustType::Str, 3, true, 0, 32),
        internal_field("tradeNo", "trade_no", "交易号", FieldType::Text, RustType::Str, 4, true, 0, 128),
        internal_field("amountCents", "amount_cents", "金额（分）", FieldType::Number, RustType::Long, 5, true, 0, 100000000),
        internal_field("status", "tx_status", "流水状态", FieldType::Text, RustType::Str, 6, true, 0, 32),
        internal_field("idempotencyKey", "idempotency_key", "幂等标识", FieldType::Text, RustType::Str, 7, true, 0, 255),
        internal_field("rawNote", "raw_note", "核对说明", FieldType::Text, RustType::Str, 8, false, 0, 255),
        internal_field("createdAt", "created_at", "创建时间", FieldType::Date, RustType::DateTime, 9, false, 0, 0),
    ],
};

/// `payRefund` 的手写静态元数据，退款原因必填且金额上限与订单保持一致。
static PAY_REFUND_META: ModelMeta = ModelMeta {
    key: "payRefund",
    name: "退款记录",
    table: "pay_refund",
    icon: "fa-undo",
    display: "${reason}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "refund_id", "ID", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("orderId", "order_id", "订单编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("amountCents", "amount_cents", "退款金额（分）", FieldType::Number, RustType::Long, 3, true, 0, 100000000),
        internal_field("reason", "reason", "退款原因", FieldType::Text, RustType::Str, 4, true, 0, 255),
        internal_field("status", "refund_status", "退款状态", FieldType::Text, RustType::Str, 5, true, 0, 32),
        internal_field("createdAt", "created_at", "创建时间", FieldType::Date, RustType::DateTime, 6, false, 0, 0),
    ],
};

/// 支付模块全部内部模型的编译期元数据，按模型 key 升序排列。
pub const PAYMENT_METAS: &[&ModelMeta] = &[
    &PAY_ORDER_META,
    &PAY_PRODUCT_META,
    &PAY_REFUND_META,
    &PAY_TRANSACTION_META,
];

/// 支付模块全部模型 key，供主装配把它们加入不暴露通用接口的集合。
pub const PAYMENT_MODEL_KEYS: &[&str] = &["payOrder", "payProduct", "payRefund", "payTransaction"];

/// 把支付模型元数据追加到全部元数据列表，供启动建表与注册表统一登记。
pub fn register_payment_metas(metas: &mut Vec<&'static ModelMeta>) {
    metas.extend_from_slice(PAYMENT_METAS);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ims_common::meta::Model;

    /// 逐字段比对四张支付表的手写元数据与 `#[model]` 编译期生成结果，防止金额与权限规则分叉。
    #[test]
    fn static_metas_match_model_macros() {
        for (expected, generated) in [
            (PAYMENT_METAS[0], <PayOrder as Model>::meta()),
            (PAYMENT_METAS[1], <PayProduct as Model>::meta()),
            (PAYMENT_METAS[2], <PayRefund as Model>::meta()),
            (PAYMENT_METAS[3], <PayTransaction as Model>::meta()),
        ] {
            assert_eq!(expected.key, generated.key);
            assert_eq!(expected.name, generated.name);
            assert_eq!(expected.table, generated.table);
            assert_eq!(expected.icon, generated.icon);
            assert_eq!(expected.display, generated.display);
            assert_eq!(expected.look, generated.look);
            assert_eq!(expected.edit, generated.edit);
            assert_eq!(expected.delete, generated.delete);
            assert_eq!(expected.fields.len(), generated.fields.len());
            for (a, b) in expected.fields.iter().zip(generated.fields.iter()) {
                assert_eq!(a.name, b.name);
                assert_eq!(a.column, b.column);
                assert_eq!(a.text, b.text);
                assert_eq!(a.ty, b.ty);
                assert_eq!(a.order, b.order);
                assert_eq!(a.visible, b.visible);
                assert_eq!(a.rust, b.rust);
                assert_eq!(a.validator.not_null, b.validator.not_null);
                assert_eq!(a.validator.min, b.validator.min);
                assert_eq!(a.validator.max, b.validator.max);
            }
        }
    }
}
