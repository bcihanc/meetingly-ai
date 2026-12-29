import type { SettingsView } from "@shared/types"
import { t } from "@shared/i18n"
import { programName } from "@/lib/calls"
import { Button } from "@/components/ui/button"
import { Toggle } from "@/components/ui/fields"
import { SettingRow } from "./SettingRow"

/** Whether calls are noticed, and the programs that the user does not want to be asked about. */
export function CallSettings({ settings, update }: { settings: SettingsView; update: (patch: Partial<SettingsView>) => Promise<void> }) {
  const { noticeCalls, ignoredPrograms } = settings
  return (
    <div>
      <SettingRow
        label={t("Notice calls")}
        hint={t("When a program such as Zoom uses the microphone, Meetingly asks whether to record, and at the end whether to save. Nothing is recorded before you say so.")}
      >
        <Toggle checked={noticeCalls} onChange={(on) => void update({ noticeCalls: on })} label={t("Notice calls")} />
      </SettingRow>
      {noticeCalls && ignoredPrograms.length > 0 && (
        <section className="pb-2">
          <h4 className="text-[10.5px] text-white/40">{t("You are not asked about calls in these programs")}</h4>
          <ul>
            {ignoredPrograms.map((id) => (
              <li key={id} className="flex items-center gap-2 py-0.5">
                <span className="min-w-0 flex-1 truncate text-[11.5px] text-white/75">{programName(id)}</span>
                <Button variant="secondary" size="sm" className="h-6 shrink-0 px-2 text-[11px]" onClick={() => void update({ ignoredPrograms: ignoredPrograms.filter((other) => other !== id) })}>
                  {t("Ask again")}
                </Button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </div>
  )
}
