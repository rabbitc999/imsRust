/** 毕业论文全过程 14 个节点定义与状态显示辅助。 */
/** 论文过程节点编码与展示名称。 */
export interface StageDef {
  code: string
  name: string
}

/** 毕业论文全过程 14 个过程节点的编码与中文展示名清单，按流程先后顺序排列，供进度展示与状态映射使用。 */
export const STAGES: StageDef[] = [
  { code: 'TOPIC_CONFIRM', name: '选题确认' },
  { code: 'TASK_BOOK', name: '任务书下达' },
  { code: 'PROPOSAL_SUBMIT', name: '提交开题报告' },
  { code: 'PROPOSAL_REVIEW', name: '开题评审通过' },
  { code: 'MIDTERM_SUBMIT', name: '提交中期检查' },
  { code: 'DRAFT_SUBMIT', name: '提交初稿' },
  { code: 'ADVISOR_REVIEW', name: '指导教师审阅通过' },
  { code: 'REVISION_SUBMIT', name: '提交修改稿' },
  { code: 'SIMILARITY_CHECK', name: '查重检测通过' },
  { code: 'REVIEWER_SCORE', name: '评阅教师评阅完成' },
  { code: 'FINAL_SUBMIT', name: '提交定稿' },
  { code: 'DEFENSE', name: '答辩完成' },
  { code: 'SCORE_ARCHIVE', name: '成绩归档' },
  { code: 'ARCHIVE', name: '材料归档完成' }
]

/** 按编码取节点中文名；未知编码原样返回，空编码返回「未开始」。 */
export function stageName(code: string): string {
  return STAGES.find((item) => item.code === code)?.name || code || '未开始'
}

/** 把后端状态（枚举或中文）映射为统一短标签与样式类；驳回/回退显示「待重新提交」，按已完成、待重新提交、待审核、待提交顺序识别。 */
export function statusLabel(status: string): { label: string; tone: string } {
  const upper = status.toUpperCase()
  if (['APPROVED', 'DONE', 'COMPLETED', 'FINISHED', 'PASS', 'PASSED'].includes(upper)
    || status.includes('已完成') || status.includes('通过')) {
    return { label: '已完成', tone: 'ok' }
  }
  if (['REJECTED', 'RETURNED'].includes(upper) || status.includes('驳回') || status.includes('回退')) {
    return { label: '待重新提交', tone: 'danger' }
  }
  if (['PENDING', 'PENDING_REVIEW', 'IN_REVIEW', 'SUBMITTED', 'WAITING', 'REVIEWING'].includes(upper)
    || status.includes('审核') || status.includes('待审')) {
    return { label: '待审核', tone: 'warn' }
  }
  if (['NOT_SUBMITTED', 'TODO', 'OPEN', 'WAITING_SUBMIT'].includes(upper)
    || status.includes('待提交') || status.includes('未提交')) {
    return { label: '待提交', tone: 'grey' }
  }
  return { label: status || '未开始', tone: 'grey' }
}

/** 判断学生是否可提交或重新提交该节点：仅待提交、待重新提交或首次空状态允许。 */
export function canSubmit(status: string): boolean {
  const label = statusLabel(status).label
  return label === '待提交' || label === '待重新提交' || status === ''
}
