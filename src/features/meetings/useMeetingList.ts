import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { EVENTS, onEvents, parseMeetingSummary } from "@/lib/api/events";
import { ApiError } from "@/lib/api/invoke";
import { meetingList, type MeetingInfo } from "@/lib/api/meetings";
import { withSummaryState } from "./logic";

export interface MeetingList {
  meetings: MeetingInfo[];
  loading: boolean;
  /** "missing" : ce build du back n'a pas encore les réunions. */
  problem: "missing" | "failed" | null;
  reload: () => void;
}

/** Toutes les réunions, la plus récente en premier ; suit `meetings-updated` et `meeting-summary`. */
export const useMeetingList = (): MeetingList => {
  const [meetings, setMeetings] = useState<MeetingInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [problem, setProblem] = useState<MeetingList["problem"]>(null);

  const reload = useCallback(() => {
    meetingList()
      .then((list) => {
        setMeetings(list);
        setProblem(null);
      })
      .catch((e: unknown) => {
        console.error("Failed to load meetings:", e);
        setProblem(e instanceof ApiError && e.missing ? "missing" : "failed");
      })
      .finally(() => setLoading(false));
  }, []);

  useEffect(reload, [reload]);
  useEffect(() => onEvents([EVENTS.meetingsUpdated], reload), [reload]);

  // Le badge du résumé suit le résumé sans recharger la liste.
  useEffect(() => {
    const off = listen(EVENTS.meetingSummary, (event) => {
      const parsed = parseMeetingSummary(event.payload);
      if (parsed) setMeetings((list) => withSummaryState(list, parsed.meetingId, parsed.state));
    });
    return () => {
      void off.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, []);

  return { meetings, loading, problem, reload };
};
