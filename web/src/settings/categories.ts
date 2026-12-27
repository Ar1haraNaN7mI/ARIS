import type { ComponentType } from "react";
import {
  ArchiveIcon,
  BarChartIcon,
  BellIcon,
  BoxIcon,
  ReaderIcon,
  CheckIcon,
  CodeIcon,
  DesktopIcon,
  GearIcon,
  GlobeIcon,
  KeyboardIcon,
  LockClosedIcon,
  MagicWandIcon,
  PersonIcon,
  StackIcon,
  SunIcon,
} from "@radix-ui/react-icons";

type Category = {
  id: string;
  label: string;
  english: string;
  icon: ComponentType<{ className?: string }>;
  keywords: string;
  group?: string;
};
export const categories: Category[] = [
  {
    id: "general",
    label: "通用",
    english: "General",
    icon: GearIcon,
    keywords: "模型 默认 思考 语言",
  },
  {
    id: "appearance",
    label: "外观",
    english: "Appearance",
    icon: SunIcon,
    keywords: "主题 深色 浅色 天青 颜色 字号 密度 动画 ARIS logo 图标",
  },
  {
    id: "notifications",
    label: "通知",
    english: "Notifications",
    icon: BellIcon,
    keywords: "任务 完成 审批 提醒 声音 桌面",
  },
  {
    id: "profile",
    label: "个人资料",
    english: "Profile",
    icon: PersonIcon,
    keywords: "用户名 名称 操作员 编号 身份 密码 访问 锁定",
  },
  {
    id: "security",
    label: "执行权限",
    english: "Execution permissions",
    icon: LockClosedIcon,
    keywords: "批准 沙箱 权限 工具 安全 研究",
  },
  {
    id: "model-service",
    label: "模型服务",
    english: "Model service",
    icon: GlobeIcon,
    keywords: "后端 API URL 地址 模型 密钥 凭据 连接 测试",
  },
  {
    id: "archived",
    label: "已归档聊天",
    english: "Archived chats",
    icon: ArchiveIcon,
    keywords: "会话 恢复 删除 档案",
  },
  {
    id: "project-memory",
    label: "项目记忆",
    english: "Project memory",
    icon: ReaderIcon,
    keywords: "长期记忆 共享 智能体 经验 学习 复盘 任务反馈 记住",
  },
  {
    id: "storage",
    label: "存储",
    english: "Storage",
    icon: StackIcon,
    keywords: "空间 文件 记忆 字节 容量",
  },
  {
    id: "personalization",
    label: "个性化",
    english: "Personalization",
    icon: MagicWandIcon,
    keywords:
      "自定义 指令 风格 暖 热情 标题 列表 表情 warmth enthusiasm emoji",
  },
  {
    id: "keyboard",
    label: "键盘",
    english: "Keyboard",
    icon: KeyboardIcon,
    keywords: "发送 快捷键 Enter",
  },
  {
    id: "usage",
    label: "用量",
    english: "Usage",
    icon: BarChartIcon,
    keywords: "项目用量 项目预算 上限 额度 周期 统计 token 会话 工具 智能体 成本 费用 KEI 账单 缓存 请求 重试 余额 钱包 套餐 Key 派工前检查",
  },
  {
    id: "data",
    label: "数据控制",
    english: "Data controls",
    icon: BoxIcon,
    keywords: "导出 删除 归档 会话 重命名 重置",
  },
  {
    id: "plugins",
    label: "插件与 Skills",
    english: "Plugins and skills",
    icon: GlobeIcon,
    keywords: "skills 技能 扩展 安装 启用 停用 卸载",
    group: "集成",
  },
  {
    id: "workspace",
    label: "本机工作区",
    english: "Local workspace",
    icon: DesktopIcon,
    keywords: "目录 Git 分支 状态 修改 补丁 应用",
    group: "开发工具",
  },
  {
    id: "computer",
    label: "智能体浏览器",
    english: "Agent browsers",
    icon: DesktopIcon,
    keywords: "电脑 窗口 画面 截图 控件 鼠标 键盘 自动化 Windows",
  },
  {
    id: "tasks",
    label: "ARIS 任务",
    english: "ARIS tasks",
    icon: CodeIcon,
    keywords: "执行 暂停 继续 取消 结果 本机",
  },
  {
    id: "code-review",
    label: "代码审查",
    english: "Code Review",
    icon: CheckIcon,
    keywords: "Git 分支 修改 差异 diff 模型 检查",
  },
];
