export function SettingRow({ label, hint, detail, children }: { label: string; hint?: string; detail?: string; children?: React.ReactNode }) {
  return (
    <div className="flex min-h-[40px] items-center gap-3 py-1.5">
      <div className="min-w-0 flex-1">
        <div className="truncate text-[12px] font-medium text-white/90" title={label}>{label}</div>
        {hint && <p className="line-clamp-6 text-[10.5px] leading-snug text-white/40">{hint}</p>}
        {detail && <p className="line-clamp-3 break-words text-[11px] text-sky-200/70" title={detail}>{detail}</p>}
      </div>
      {children}
    </div>
  )
}
