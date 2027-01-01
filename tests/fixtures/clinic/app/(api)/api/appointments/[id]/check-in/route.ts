import { checkIn } from "@/lib/appointments";
import { withSession } from "@/lib/auth";

export const POST = withSession<{ params: Promise<{ id: string }> }>(async (_req, { params, session }) => {
  const done = await checkIn((await params).id, session.user.practiceId);
  return Response.json({ done }, { status: done ? 200 : 409 });
});
