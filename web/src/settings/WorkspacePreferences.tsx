import { CheckIcon } from "@radix-ui/react-icons";
import { Emblem } from "../Emblem";
import type { UiPreferences } from "../uiPreferences";
import { Row, Section, Select, Toggle } from "./Controls";

interface PreferenceProps {
  ui: UiPreferences;
  local: (patch: Partial<UiPreferences>) => void;
}

export function AppearanceSettings({ ui, local }: PreferenceProps) {
  return (
    <>
      <Section>
        <Row title="主题">
          <Select
            label="主题"
            value={ui.theme}
            onChange={(theme) =>
              local({ theme: theme as UiPreferences["theme"] })
            }
            options={[
              ["system", "跟随系统"],
              ["light", "浅色"],
              ["dark", "深色"],
            ]}
          />
        </Row>
        <Row title="强调色">
          <div className="sc-colors" role="group" aria-label="强调色">
            {[
              ["#168ba8", "天青"],
              ["#0f8b8d", "青绿"],
              ["#7560c4", "紫色"],
              ["#c2743a", "琥珀"],
              ["#b85677", "玫瑰"],
              ["#61656a", "石墨"],
            ].map(([color, label]) => (
              <button
                key={color}
                className="sc-color"
                style={{ background: color }}
                aria-label={label}
                aria-pressed={ui.accent === color}
                onClick={() => local({ accent: color })}
              >
                {ui.accent === color && <CheckIcon />}
              </button>
            ))}
          </div>
        </Row>
        <Row title="界面密度">
          <Select
            label="界面密度"
            value={ui.density}
            onChange={(density) =>
              local({ density: density as UiPreferences["density"] })
            }
            options={[
              ["comfortable", "舒适"],
              ["compact", "紧凑"],
            ]}
          />
        </Row>
        <Row title="文字大小">
          <Select
            label="文字大小"
            value={ui.fontSize}
            onChange={(fontSize) =>
              local({ fontSize: fontSize as UiPreferences["fontSize"] })
            }
            options={[
              ["small", "较小"],
              ["medium", "标准"],
              ["large", "较大"],
            ]}
          />
        </Row>
        <Row title="减少动画">
          <Select
            label="减少动画"
            value={ui.reducedMotion}
            onChange={(reducedMotion) =>
              local({
                reducedMotion:
                  reducedMotion as UiPreferences["reducedMotion"],
              })
            }
            options={[
              ["system", "跟随系统"],
              ["reduce", "开启"],
            ]}
          />
        </Row>
        <Row
          title="显示模型思考"
          description="仅展示模型返回的思考内容；没有返回时不生成额外内容。"
        >
          <Toggle
            label="显示模型思考"
            checked={ui.showThinking}
            onChange={(showThinking) => local({ showThinking })}
          />
        </Row>
        <Row title="默认展开工具详情">
          <Toggle
            label="默认展开工具详情"
            checked={ui.showToolDetails}
            onChange={(showToolDetails) => local({ showToolDetails })}
          />
        </Row>
      </Section>
      <div className="sc-appearance-preview">
        <span className="sc-preview-avatar">
          <Emblem size={24} />
        </span>
        <div>
          <strong>ARIS Harness</strong>
          <p>清晰、直接，专注于你的任务。</p>
        </div>
        <span className="sc-preview-chip">界面预览</span>
      </div>
    </>
  );
}

export function NotificationSettings({ ui, local, permission, enableDesktopNotifications }: PreferenceProps & { permission: NotificationPermission | "unsupported"; enableDesktopNotifications: () => Promise<void> }) {
  return (
    <Section>
      <Row title="任务完成提醒" description="任务结束时显示通知。">
        <Toggle
          label="任务完成提醒"
          checked={ui.notifyOnCompletion}
          onChange={(notifyOnCompletion) => local({ notifyOnCompletion })}
        />
      </Row>
      <Row title="工具审批提醒" description="有工具等待授权时提醒你。">
        <Toggle
          label="工具审批提醒"
          checked={ui.notifyOnApproval}
          onChange={(notifyOnApproval) => local({ notifyOnApproval })}
        />
      </Row>
      <Row title="通知提示音">
        <Toggle
          label="通知提示音"
          checked={ui.notificationSound}
          onChange={(notificationSound) => local({ notificationSound })}
        />
      </Row>
      <Row
        title="系统桌面通知"
        description={
          permission === "denied"
            ? "浏览器已阻止通知，可在浏览器网站权限中修改。"
            : permission === "unsupported"
              ? "当前浏览器不支持系统通知。"
              : "页面在后台且浏览器仍打开时提醒；关闭页面后不会推送。"
        }
      >
        {permission === "granted" ? (
          <Toggle
            label="系统桌面通知"
            checked={ui.desktopNotifications}
            onChange={(desktopNotifications) =>
              local({ desktopNotifications })
            }
          />
        ) : permission === "default" ? (
          <button
            className="sc-button"
            onClick={() => void enableDesktopNotifications()}
          >
            允许通知
          </button>
        ) : (
          <span className="sc-value">
            {permission === "denied" ? "已阻止" : "不支持"}
          </span>
        )}
      </Row>
    </Section>
  );
}

export function KeyboardSettings({ ui, local }: PreferenceProps) {
  return (
    <>
      <Section>
        <Row title="发送消息">
          <Select
            label="发送消息快捷键"
            value={ui.sendKey}
            onChange={(sendKey) =>
              local({ sendKey: sendKey as UiPreferences["sendKey"] })
            }
            options={[
              ["enter", "Enter"],
              ["mod-enter", "Ctrl / ⌘ + Enter"],
            ]}
          />
        </Row>
        <Row title="消息换行">
          <kbd>Shift + Enter</kbd>
        </Row>
      </Section>
      <Section title="工作台快捷键">
        <Row title="打开设置">
          <kbd>Ctrl / ⌘ + ,</kbd>
        </Row>
        <Row title="新建会话">
          <kbd>Ctrl / ⌘ + Shift + O</kbd>
        </Row>
        <Row title="聚焦输入框">
          <kbd>Ctrl / ⌘ + Shift + L</kbd>
        </Row>
      </Section>
    </>
  );
}
