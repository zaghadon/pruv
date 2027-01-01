import { mayEditPatient, withSession } from "@/lib/auth";
import { db } from "@/lib/db";
import { patientInput } from "@/lib/schemas";

type Ctx = { params: Promise<{ patientId: string }> };

export const GET = withSession<Ctx>(async (_req, { params }) => {
  const { patientId } = await params;
  const patient = await db.patient.findUnique({ where: { id: patientId } });
  return patient ? Response.json(patient) : Response.json({}, { status: 404 });
});

export const PUT = withSession<Ctx>(async (req, { params, session }) => {
  const { patientId } = await params;
  const patient = await db.patient.findFirst({ where: { AND: [{ id: patientId }, { practiceId: session.user.practiceId }] } });
  if (!patient) return Response.json({}, { status: 404 });
  if (!mayEditPatient(session.user, patient)) return Response.json({}, { status: 403 });
  const data = patientInput.parse(await req.json());
  return Response.json(await db.patient.update({ where: { id: patient.id }, data }));
});
