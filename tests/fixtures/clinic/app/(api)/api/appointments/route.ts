import { withSession } from "@/lib/auth";
import { db } from "@/lib/db";
import { appointmentInput } from "@/lib/schemas";

export const POST = withSession(async (req, { session }) => {
  const input = appointmentInput.parse(await req.json());
  const appointment = await db.appointment.create({ data: { ...input, practiceId: session.user.practiceId } });
  return Response.json({ appointment }, { status: 201 });
});
