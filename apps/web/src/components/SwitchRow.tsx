/** A setting row with a switch (design system B.7). */
export function SwitchRow({ label, hint, checked, onChange }: { label: string; hint?: string; checked: boolean; onChange: (v: boolean) => void }) {
  const id = `sw-${label.replace(/\W+/g, '-')}`
  return (
    <div className="setting setting--switch">
      <div className="setting__text">
        <span className="setting__name" id={id}>{label}</span>
        {hint ? <span className="setting__hint">{hint}</span> : null}
      </div>
      <button type="button" className="switch" role="switch" aria-checked={checked} aria-labelledby={id} onClick={() => onChange(!checked)} />
    </div>
  )
}
