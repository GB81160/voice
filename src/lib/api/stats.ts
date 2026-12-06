import { commands } from "@/bindings";
import { unwrap } from "./invoke";

export const statsGet = () => unwrap("stats_get", commands.statsGet());
