import { withSession } from "@/lib/auth";
import { db } from "@/lib/db";
import { patientInput } from "@/lib/schemas";

export const GET = withSession(async (_req, { session }) =>
  Response.json(await db.patient.findMany({ where: { practiceId: session.user.practiceId } })));

export const POST = withSession(async (req, { session }) => {
  const parsed = patientInput.safeParse(await req.json());
  if (!parsed.success) return Response.json(parsed.error, { status: 422 });
  const patient = await db.patient.create({
    data: { ...parsed.data, practiceId: session.user.practiceId, createdById: session.user.id },
  });
  return Response.json(patient, { status: 201 });
});
