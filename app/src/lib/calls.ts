import { CALL_PROGRAMS } from "@shared/types"

/** An id that this version does not know stays as it is. */
export const programName = (id: string): string => CALL_PROGRAMS[id] ?? id
