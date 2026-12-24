/** 教师端业务记录归一化：兼容不同命名风格，界面只依赖统一字段。 */
import { asRecord, pick, str } from './api/http'

/** 归一化后的论文指导记录，界面只依赖这一组统一字段。 */
export interface PaperItem {
  id: string
  title: string
  studentName: string
  studentNo: string
  cohort: string
  departmentId: string
  departmentName: string
  stageCode: string
  stageName: string
  status: string
  reviewLocked: boolean
  reviewLockReason: string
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

// ---- 记录归一化 ----
/** 把后端论文记录归一为 PaperItem；候选键覆盖常见命名风格，缺失标题/姓名时给占位文案。 */
export function normalizePaper(raw: unknown): PaperItem {
  const r = asRecord(raw)
  return {
    id: str(pick(r, 'id', 'paperId', 'paper_id')),
    title: str(pick(r, 'title', 'topic', 'paperTitle', 'paper_title'), '未命名题目'),
    studentName: str(pick(r, 'studentName', 'student_name', 'student', 'name'), '—'),
    studentNo: str(pick(r, 'studentNo', 'student_no', 'account', 'studentAccount')),
    cohort: str(pick(r, 'cohort', 'year', 'grade')),
    departmentId: str(pick(r, 'departmentId', 'department_id', 'deptId')),
    departmentName: str(pick(r, 'departmentName', 'department_name', 'deptName', 'department'), '—'),
    stageCode: str(pick(r, 'stageCode', 'stage_code', 'currentStage', 'current_stage', 'stage')),
    stageName: str(pick(r, 'stageName', 'stage_name', 'currentStageName')),
    status: str(pick(r, 'status', 'paperStatus')),
    reviewLocked: Boolean(pick(r, 'reviewLocked', 'review_locked')),
    reviewLockReason: str(pick(r, 'reviewLockReason', 'review_lock_reason'))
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
    reviewerName: str(pick(r, 'reviewerName', 'reviewer_name', 'reviewBy', 'auditor')),
    reviewedAt: str(pick(r, 'reviewedAt', 'reviewed_at', 'auditTime', 'updatedAt')),
    version: str(pick(r, 'version', 'versionNo', 'version_no'))
  }
}

// ---- 筛选 ----
/** 按届别、院系、阶段精确过滤论文；某条件为空串表示不限制该维度。 */
export function filterPapers(items: PaperItem[], filters: { cohort: string; departmentId: string; stageCode: string }): PaperItem[] {
  return items.filter((item) => {
    if (filters.cohort && item.cohort !== filters.cohort) return false
    if (filters.departmentId && item.departmentId !== filters.departmentId) return false
    if (filters.stageCode && item.stageCode !== filters.stageCode) return false
    return true
  })
}
