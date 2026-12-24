/** 学生端业务记录归一化：兼容不同命名风格，界面只依赖统一字段。 */
import { asRecord, num, pick, str } from './api/http'

/** 归一化后的本人论文记录，界面只依赖这一组统一字段。 */
export interface PaperItem {
  id: string
  title: string
  studentName: string
  studentNo: string
  cohort: string
  departmentName: string
  teacherName: string
  stageCode: string
  stageName: string
  status: string
}

/** 归一化后的过程节点记录，paperId 缺失时由调用方回填所属论文。 */
export interface ProgressItem {
  id: string
  paperId: string
  stageCode: string
  status: string
  attachmentName: string
  comment: string
  reviewComment: string
  submitterName: string
  submittedAt: string
  reviewerName: string
  reviewedAt: string
  version: string
}

/** 归一化后的成绩与等级记录，分数均以字符串保存以保留后端精度。 */
export interface ScoreItem {
  thesisScore: string
  defenseScore: string
  totalScore: string
  grade: string
  comment: string
  assessedAt: string
  status: string
}

/** 归一化后的可购买服务项目。 */
export interface ProductItem {
  code: string
  name: string
  price: string
  description: string
  unit: string
}

/** 归一化后的服务订单记录。 */
export interface OrderItem {
  id: string
  orderNo: string
  productCode: string
  productName: string
  amount: string
  status: string
  createdAt: string
  paidAt: string
}

// ---- 记录归一化 ----
/** 把后端论文记录归一为 PaperItem；候选键覆盖常见命名风格，缺失题目/姓名时给占位文案。 */
export function normalizePaper(raw: unknown): PaperItem {
  const r = asRecord(raw)
  return {
    id: str(pick(r, 'id', 'paperId', 'paper_id')),
    title: str(pick(r, 'title', 'topic', 'paperTitle', 'paper_title'), '尚未录入论文题目'),
    studentName: str(pick(r, 'studentName', 'student_name', 'name'), '—'),
    studentNo: str(pick(r, 'studentNo', 'student_no', 'account')),
    cohort: str(pick(r, 'cohort', 'year')),
    departmentName: str(pick(r, 'departmentName', 'department_name', 'department'), '—'),
    teacherName: str(pick(r, 'teacherName', 'teacher_name', 'advisorName'), '—'),
    stageCode: str(pick(r, 'stageCode', 'stage_code', 'currentStage', 'current_stage', 'stage')),
    stageName: str(pick(r, 'stageName', 'stage_name', 'currentStageName')),
    status: str(pick(r, 'status', 'paperStatus'))
  }
}

/** 把过程材料记录归一为 ProgressItem；paperId 缺失时回退到 fallbackPaperId。 */
export function normalizeProgress(raw: unknown, fallbackPaperId = ''): ProgressItem {
  const r = asRecord(raw)
  return {
    id: str(pick(r, 'id', 'progressId', 'progress_id')),
    paperId: str(pick(r, 'paperId', 'paper_id')) || fallbackPaperId,
    stageCode: str(pick(r, 'stageCode', 'stage_code', 'stage')),
    status: str(pick(r, 'status', 'state')),
    attachmentName: str(pick(r, 'attachmentName', 'attachment_name', 'fileName', 'file_name')),
    comment: str(pick(r, 'comment', 'submitComment', 'remark', 'content')),
    reviewComment: str(pick(r, 'reviewComment', 'review_comment', 'opinion', 'reviewOpinion', 'auditComment')),
    submitterName: str(pick(r, 'submitterName', 'submitter_name', 'submitBy')),
    submittedAt: str(pick(r, 'submittedAt', 'submitted_at', 'createdAt', 'created_at', 'submitTime')),
    reviewerName: str(pick(r, 'reviewerName', 'reviewer_name', 'reviewBy')),
    reviewedAt: str(pick(r, 'reviewedAt', 'reviewed_at', 'auditTime', 'updatedAt')),
    version: str(pick(r, 'version', 'versionNo', 'version_no'))
  }
}

/** 把成绩记录归一为 ScoreItem；支持 score、dissertationScore 包装对象或平铺字段。 */
export function normalizeScore(raw: unknown): ScoreItem {
  const r = asRecord(raw)
  const score = asRecord(r.score ?? r.dissertationScore ?? r)
  return {
    thesisScore: str(pick(score, 'thesisScore', 'thesis_score')),
    defenseScore: str(pick(score, 'defenseScore', 'defense_score')),
    totalScore: str(pick(score, 'totalScore', 'total_score', 'comprehensiveScore', 'comprehensive_score', 'overallScore')),
    grade: str(pick(score, 'grade', 'level', 'scoreGrade')),
    comment: str(pick(score, 'comment', 'remark', 'reviewComment')),
    assessedAt: str(pick(score, 'assessedAt', 'assessed_at', 'updatedAt', 'createdAt')),
    status: str(pick(score, 'status', 'assessStatus'))
  }
}

/** 把商品记录归一为 ProductItem；价格缺失时取数值并格式化为两位小数，单位默认「元」。 */
export function normalizeProduct(raw: unknown): ProductItem {
  const r = asRecord(raw)
  return {
    code: str(pick(r, 'code', 'productCode', 'product_code', 'id')),
    name: str(pick(r, 'name', 'productName', 'product_name', 'title'), '服务项目'),
    price: str(pick(r, 'price', 'amount', 'fee'), num(pick(r, 'price', 'amount'), 0).toFixed(2)),
    description: str(pick(r, 'description', 'desc', 'summary')),
    unit: str(pick(r, 'unit', 'unitName'), '元')
  }
}

/** 把订单记录归一为 OrderItem，兼容 payStatus 等支付状态别名。 */
export function normalizeOrder(raw: unknown): OrderItem {
  const r = asRecord(raw)
  return {
    id: str(pick(r, 'id', 'orderId', 'order_id')),
    orderNo: str(pick(r, 'orderNo', 'order_no', 'orderNumber')),
    productCode: str(pick(r, 'productCode', 'product_code')),
    productName: str(pick(r, 'productName', 'product_name', 'name')),
    amount: str(pick(r, 'amount', 'price', 'totalAmount')),
    status: str(pick(r, 'status', 'orderStatus', 'payStatus')),
    createdAt: str(pick(r, 'createdAt', 'created_at')),
    paidAt: str(pick(r, 'paidAt', 'paid_at'))
  }
}

// ---- 状态展示 ----
/** 把订单状态映射为已支付/待支付/已关闭短标签与样式类；未知状态原样展示为「处理中」。 */
export function orderStatusLabel(status: string): { label: string; tone: string } {
  const upper = status.toUpperCase()
  if (['PAID', 'SUCCESS', 'COMPLETED', 'FINISHED'].includes(upper) || status.includes('已支付')) {
    return { label: '已支付', tone: 'ok' }
  }
  if (['CANCELLED', 'CLOSED', 'EXPIRED', 'FAILED'].includes(upper) || status.includes('取消') || status.includes('过期')) {
    return { label: '已关闭', tone: 'grey' }
  }
  if (['PENDING', 'WAITING_PAY', 'UNPAID', 'CREATED'].includes(upper) || status.includes('待支付')) {
    return { label: '待支付', tone: 'warn' }
  }
  return { label: status || '处理中', tone: 'grey' }
}
