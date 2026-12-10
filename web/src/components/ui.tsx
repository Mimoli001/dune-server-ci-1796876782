import { cloneElement, forwardRef, useEffect, useId, useRef, useState } from 'react';
import type { ButtonHTMLAttributes, HTMLAttributes, InputHTMLAttributes, ReactElement, ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { useLanguage } from '../context/LanguageContext';
import { ApiError } from '../lib/api';
import { errorMessage } from '../lib/format';
import { focusableElements, makeInert, restoreFocus, trapTabKey } from '../lib/focus';
import { useDocumentTitle } from '../hooks/useDocumentTitle';
import { Icon } from './Icon';
import type { IconName } from './Icon';

export function Spinner({ size = 20, label }: { size?: number; label?: string }) {
  return <span className="spinner" style={{ width: size, height: size }} role={label ? 'status' : undefined} aria-label={label} aria-hidden={label ? undefined : true} />;
}

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: 'primary' | 'secondary' | 'ghost' | 'danger';
  size?: 'sm' | 'md';
  loading?: boolean;
  icon?: IconName;
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button({
  variant = 'primary', size = 'md', loading, icon, children, className = '', disabled, ...props
}, ref) {
  return (
    <button ref={ref} className={`button button-${variant} button-${size} ${className}`} disabled={disabled || loading} {...props}>
      {loading ? <Spinner size={16} /> : icon ? <Icon name={icon} size={size === 'sm' ? 16 : 18} /> : null}
      <span>{children}</span>
    </button>
  );
});

export const IconButton = forwardRef<HTMLButtonElement, ButtonHTMLAttributes<HTMLButtonElement> & { label: string; icon: IconName }>(function IconButton({ label, icon, className = '', ...props }, ref) {
  return <button ref={ref} className={`icon-button ${className}`} aria-label={label} title={label} {...props}><Icon name={icon} size={19} /></button>;
});

export function Card({ children, className = '', ...props }: HTMLAttributes<HTMLDivElement>) {
  return <section className={`card ${className}`} {...props}>{children}</section>;
}

export function PageHeader({ eyebrow, title, subtitle, actions }: { eyebrow: string; title: string; subtitle?: string; actions?: ReactNode }) {
  useDocumentTitle(title);
  return (
    <header className="page-header">
      <div><p className="eyebrow">{eyebrow}</p><h1>{title}</h1>{subtitle && <p className="page-subtitle">{subtitle}</p>}</div>
      {actions && <div className="page-actions">{actions}</div>}
    </header>
  );
}

export function FormField({ label, htmlFor, hint, error, required, children }: {
  label: string; htmlFor: string; hint?: string; error?: string; required?: boolean; children: ReactElement;
}) {
  const descriptionId = useId();
  const control = cloneElement(children, {
    'aria-describedby': error || hint ? descriptionId : undefined,
    'aria-invalid': error ? true : undefined,
  } as HTMLAttributes<HTMLElement>);
  return (
    <div className={`form-field ${error ? 'has-error' : ''}`}>
      <label htmlFor={htmlFor}>{label}{required && <span className="required" aria-hidden="true"> *</span>}</label>
      {control}
      {error ? <p id={descriptionId} className="field-error" role="alert">{error}</p> : hint ? <p id={descriptionId} className="field-hint">{hint}</p> : null}
    </div>
  );
}

export const Input = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement>>(function Input({ className = '', ...props }, ref) {
  return <input ref={ref} className={`form-input ${className}`} {...props} />;
});

export function PasswordInput({ id, ...props }: InputHTMLAttributes<HTMLInputElement> & { id: string }) {
  const { t } = useLanguage();
  const [visible, setVisible] = useState(false);
  return (
    <div className="input-with-action">
      <Input id={id} type={visible ? 'text' : 'password'} autoComplete="current-password" {...props} />
      <IconButton type="button" icon={visible ? 'eyeOff' : 'eye'} label={visible ? t('common.hide') : t('common.show')} onClick={() => setVisible((value) => !value)} />
    </div>
  );
}

export function Badge({ children, tone = 'neutral', dot = true }: { children: ReactNode; tone?: 'success' | 'warning' | 'danger' | 'info' | 'neutral' | 'purple'; dot?: boolean }) {
  return <span className={`badge badge-${tone}`}>{dot && <span className="badge-dot"/>}{children}</span>;
}

export function StatusBadge({ status }: { status: string }) {
  const { t } = useLanguage();
  const normalized = status.toLowerCase();
  const tone = ['active', 'healthy', 'online', 'connected', 'resolved', 'enabled', 'success'].includes(normalized)
    ? 'success' : ['expired', 'exhausted', 'offline', 'disabled', 'failed', 'critical'].includes(normalized)
      ? 'danger' : ['degraded', 'warning', 'pending', 'investigating'].includes(normalized) ? 'warning' : 'neutral';
  const key = `common.${normalized}`;
  const label = t(key) === key ? status : t(key);
  return <Badge tone={tone}>{label}</Badge>;
}

export function Notice({ tone = 'info', children, onClose }: { tone?: 'info' | 'success' | 'error' | 'warning'; children: ReactNode; onClose?: () => void }) {
  const { t } = useLanguage();
  return (
    <div className={`notice notice-${tone}`} role={tone === 'error' ? 'alert' : 'status'}>
      <Icon name={tone === 'error' || tone === 'warning' ? 'alert' : tone === 'success' ? 'check' : 'info'} size={19}/>
      <div>{children}</div>
      {onClose && <IconButton icon="x" label={t('common.close')} onClick={onClose}/>}
    </div>
  );
}

export function LoadingBlock({ rows = 3 }: { rows?: number }) {
  const { t } = useLanguage();
  return <div className="loading-block" role="status" aria-label={t('common.loading')}>{Array.from({ length: rows }, (_, index) => <span className="skeleton" key={index}/>)}</div>;
}

export function EmptyState({ icon = 'info', title, text, action }: { icon?: IconName; title: string; text?: string; action?: ReactNode }) {
  return <div className="empty-state"><span className="empty-icon"><Icon name={icon} size={25}/></span><h3>{title}</h3>{text && <p>{text}</p>}{action}</div>;
}

export function ErrorState({ error, onRetry }: { error: unknown; onRetry?: () => void }) {
  const { t } = useLanguage();
  if (error instanceof ApiError && error.unavailable) {
    return <EmptyState icon="server" title={t('common.unavailable')} text={t('common.unavailableText')}/>;
  }
  return <EmptyState icon="alert" title={t('common.errorTitle')} text={errorMessage(error, t)} action={onRetry && <Button variant="secondary" icon="refresh" onClick={onRetry}>{t('common.retry')}</Button>}/>;
}

export function ProgressBar({ value, label, tone }: { value: number; label?: string; tone?: 'danger' | 'warning' }) {
  const safe = Math.min(100, Math.max(0, value));
  return <div className={`progress ${tone ? `progress-${tone}` : ''}`} role="progressbar" aria-valuenow={Math.round(safe)} aria-valuemin={0} aria-valuemax={100} aria-label={label}><span style={{ width: `${safe}%` }}/></div>;
}

export function CopyButton({ value, label }: { value: string; label?: string }) {
  const { t } = useLanguage();
  const [status, setStatus] = useState<'idle' | 'copied' | 'failed'>('idle');
  const timer = useRef<number | undefined>(undefined);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (timer.current !== undefined) window.clearTimeout(timer.current);
    };
  }, []);
  useEffect(() => {
    setStatus('idle');
    if (timer.current !== undefined) window.clearTimeout(timer.current);
  }, [value]);

  const resetLater = () => {
    if (timer.current !== undefined) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      if (mounted.current) setStatus('idle');
    }, 1800);
  };
  const copy = async () => {
    setStatus('idle');
    try {
      try {
        await navigator.clipboard.writeText(value);
      } catch {
        const element = document.createElement('textarea');
        try {
          element.value = value;
          element.style.position = 'fixed';
          element.style.opacity = '0';
          element.setAttribute('aria-hidden', 'true');
          document.body.appendChild(element);
          element.select();
          if (!document.execCommand('copy')) throw new Error('copy failed');
        } finally {
          element.remove();
        }
      }
      if (mounted.current) setStatus('copied');
    } catch {
      if (mounted.current) setStatus('failed');
    } finally {
      if (mounted.current) resetLater();
    }
  };
  return <Button type="button" variant={status === 'copied' ? 'secondary' : 'primary'} size="sm" icon={status === 'copied' ? 'check' : 'copy'} onClick={copy} aria-live="polite">{status === 'failed' ? t('common.copyFailed') : status === 'copied' ? t('common.copied') : label || t('common.copy')}</Button>;
}

let bodyLockUsers = 0;
let previousBodyOverflow = '';
function lockBody() {
  if (bodyLockUsers === 0) {
    previousBodyOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
  }
  bodyLockUsers += 1;
  let released = false;
  return () => {
    if (released) return;
    released = true;
    bodyLockUsers = Math.max(0, bodyLockUsers - 1);
    if (bodyLockUsers === 0) document.body.style.overflow = previousBodyOverflow;
  };
}

export function Modal({ title, description, children, footer, onClose, wide = false }: {
  title: string; description?: string; children: ReactNode; footer?: ReactNode; onClose: () => void; wide?: boolean;
}) {
  const { t } = useLanguage();
  const titleId = useId();
  const descriptionId = useId();
  const dialogRef = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);

  useEffect(() => { onCloseRef.current = onClose; }, [onClose]);
  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const unlockBody = lockBody();
    const background = Array.from(document.body.children).filter((element): element is HTMLElement => (
      element instanceof HTMLElement && element.tagName !== 'SCRIPT' && !element.contains(dialog)
    ));
    const releaseBackground = background.map(makeInert);
    const bodyControls = dialog.querySelector<HTMLElement>('.modal-body');
    const initial = (bodyControls ? focusableElements(bodyControls).find((element) => element.matches('input:not([type="hidden"]), select, textarea')) : undefined)
      || focusableElements(dialog)[0]
      || dialog;
    initial.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onCloseRef.current();
        return;
      }
      trapTabKey(event, dialog);
    };
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
      releaseBackground.forEach((release) => release());
      unlockBody();
      restoreFocus(previous, document.getElementById('main-content'));
    };
  }, []);

  return createPortal(
    <div className="modal-backdrop" onMouseDown={(event) => { if (event.target === event.currentTarget) onClose(); }}>
      <div ref={dialogRef} className={`modal ${wide ? 'modal-wide' : ''}`} role="dialog" aria-modal="true" aria-labelledby={titleId} aria-describedby={description ? descriptionId : undefined} tabIndex={-1}>
        <div className="modal-header"><div><h2 id={titleId}>{title}</h2>{description && <p id={descriptionId}>{description}</p>}</div><IconButton icon="x" label={t('common.close')} onClick={onClose}/></div>
        <div className="modal-body">{children}</div>
        {footer && <div className="modal-footer">{footer}</div>}
      </div>
    </div>, document.body,
  );
}

export function ConfirmDialog({ title, text, confirmLabel, tone = 'danger', loading, error, onConfirm, onClose }: {
  title: string; text: string; confirmLabel?: string; tone?: 'danger' | 'primary'; loading?: boolean; error?: string; onConfirm: () => void; onClose: () => void;
}) {
  const { t } = useLanguage();
  return <Modal title={title} description={text} onClose={onClose} footer={<><Button variant="secondary" onClick={onClose}>{t('common.cancel')}</Button><Button variant={tone} loading={loading} onClick={onConfirm}>{confirmLabel || t('common.confirm')}</Button></>}>{error && <Notice tone="error">{error}</Notice>}<span className={`confirmation-symbol ${tone}`}><Icon name={tone === 'danger' ? 'alert' : 'check'} size={26}/></span></Modal>;
}
