import { complete } from "@/lib/appointments";
import { withSession } from "@/lib/auth";

export const POST = withSession<{ params: Promise<{ id: string }> }>(async (_req, { params, session }) =>
  Response.json(await complete((await params).id, session.user.practiceId)));
