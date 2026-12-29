import { useEffect, useId, useRef } from 'react';

interface ConfirmDialogProps {
  open: boolean;
  title: string;
  description: string;
  confirmLabel: string;
  cancelLabel?: string;
  destructive?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * Native modal `<dialog>` wrapper for kill switches and manual operator confirmations.
 * Uses `showModal()`, resets `returnValue` on close, and puts `autofocus` on the safe Cancel action.
 */
export function ConfirmDialog({
  open,
  title,
  description,
  confirmLabel,
  cancelLabel = 'Cancel',
  destructive = false,
  onConfirm,
  onCancel,
}: ConfirmDialogProps) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const descId = useId();

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) {
      return;
    }
    if (open && !dialog.open) {
      dialog.showModal();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  }, [open]);

  function handleClose() {
    const dialog = dialogRef.current;
    const result = dialog?.returnValue ?? '';
    if (dialog) {
      dialog.returnValue = '';
    }
    if (result === 'confirm') {
      onConfirm();
    } else {
      onCancel();
    }
  }

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      aria-describedby={descId}
      onClose={handleClose}
    >
      <div className="p-6">
        <h1 id={titleId} className="text-lg font-semibold text-[var(--ink-primary)]">
          {title}
        </h1>
        <p id={descId} className="mt-2 text-sm text-[var(--ink-secondary)]">
          {description}
        </p>
        <form method="dialog" className="mt-6 flex justify-end gap-2.5">
          <button
            type="submit"
            value="cancel"
            autoFocus
            className="rounded-md border border-[var(--border-hair)] bg-[var(--bg-surface)] px-4 py-2 text-sm font-medium text-[var(--ink-primary)] hover:bg-[var(--bg-subtle)]"
          >
            {cancelLabel}
          </button>
          <button
            type="submit"
            value="confirm"
            className={`rounded-md px-4 py-2 text-sm font-semibold text-white ${
              destructive
                ? 'bg-[var(--halt-fg)] hover:opacity-90'
                : 'bg-[var(--accent-brand)] hover:opacity-90'
            }`}
          >
            {confirmLabel}
          </button>
        </form>
      </div>
    </dialog>
  );
}
