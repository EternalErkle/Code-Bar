import { useEffect, useRef, useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight, X } from "lucide-react";
import { useAppI18n } from "../../i18n";
import { type ScmError } from "../../store/scmStore";
import { WorkbenchTooltip } from "../ui/WorkbenchTooltip";
import "./scm.css";

export function IconButton({ label, icon, onClick, disabled }: {
  label: string;
  icon: ReactNode;
  onClick: () => void;
  disabled?: boolean;
}) {
  return (
    <WorkbenchTooltip label={label}>
      <button type="button" className="scm-icon" aria-label={label} disabled={disabled} onClick={onClick}>{icon}</button>
    </WorkbenchTooltip>
  );
}

/// 不可恢复的操作：第一次点击只是询问，第二次才执行。焦点移走即取消。
export function ConfirmButton({ label, confirmLabel, icon, onConfirm, disabled, className = "scm-button" }: {
  label: string;
  confirmLabel: string;
  /// 提供图标时未询问状态只显示图标
  icon?: ReactNode;
  onConfirm: () => void;
  disabled?: boolean;
  className?: string;
}) {
  const { t } = useAppI18n();
  const [armed, setArmed] = useState(false);
  if (!armed) {
    return icon
      ? <IconButton label={label} icon={icon} disabled={disabled} onClick={() => setArmed(true)} />
      : <button type="button" className={className} disabled={disabled} onClick={() => setArmed(true)}>{label}</button>;
  }
  return (
    <span
      className="scm-line"
      data-esc-local="true"
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setArmed(false);
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape") setArmed(false);
      }}
    >
      <button
        type="button"
        className="scm-text danger"
        autoFocus
        disabled={disabled}
        onClick={() => {
          setArmed(false);
          onConfirm();
        }}
      >
        {confirmLabel}
      </button>
      <button type="button" className="scm-text quiet" onClick={() => setArmed(false)}>{t("common.cancel")}</button>
    </span>
  );
}

export function Section({ title, count, actions, defaultOpen = true, children }: {
  title: string;
  count?: number;
  actions?: ReactNode;
  defaultOpen?: boolean;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <section>
      <div className="scm-section-head">
        <button type="button" className="scm-section-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          <span className="scm-grow" style={{ flex: "0 1 auto" }}>{title}</span>
          {count !== undefined && <span className="scm-dim">{count}</span>}
        </button>
        {actions}
      </div>
      {open && children}
    </section>
  );
}

export function ErrorNotice({ error, onDismiss, actions }: { error: ScmError; onDismiss?: () => void; actions?: ReactNode }) {
  const { t } = useAppI18n();
  return (
    <div className="scm-error" role="alert">
      <div className="scm-line" style={{ alignItems: "flex-start" }}>
        <span style={{ flex: 1, minWidth: 0 }}>{t(`scm.error.${error.code}`, { defaultValue: t("scm.error.unknown") })}</span>
        {onDismiss && <IconButton label={t("common.close")} icon={<X size={12} />} onClick={onDismiss} />}
      </div>
      {error.detail && (
        <details open={error.detail.length < 300}>
          <summary>{t("scm.showOutput")}</summary>
          <pre className="scm-output">{error.detail}</pre>
        </details>
      )}
      {actions}
    </div>
  );
}

export function Popover({ onClose, children }: { onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target as Element;
      // 触发按钮自己负责开关，否则会先关闭再立即打开
      if (!ref.current?.contains(target) && !target.closest("[data-scm-popover-trigger]")) closeRef.current();
    };
    window.addEventListener("pointerdown", handlePointerDown);
    return () => window.removeEventListener("pointerdown", handlePointerDown);
  }, []);
  return (
    <div
      ref={ref}
      className="scm-popover"
      data-esc-local="true"
      onKeyDown={(event) => {
        if (event.key === "Escape") onClose();
      }}
    >
      {children}
    </div>
  );
}

export function MenuItem({ label, hint, icon, confirmLabel, onClick, disabled, title }: {
  label: string;
  hint?: string;
  icon?: ReactNode;
  confirmLabel?: string;
  onClick: () => void;
  disabled?: boolean;
  title?: string;
}) {
  const [armed, setArmed] = useState(false);
  return (
    <button
      type="button"
      className={armed ? "scm-menu-item danger" : "scm-menu-item"}
      disabled={disabled}
      title={title}
      onBlur={() => setArmed(false)}
      onClick={() => {
        if (confirmLabel && !armed) setArmed(true);
        else onClick();
      }}
    >
      {icon}
      <span className="scm-grow">{armed ? confirmLabel : label}</span>
      {hint && !armed && <span className="scm-dim">{hint}</span>}
    </button>
  );
}
