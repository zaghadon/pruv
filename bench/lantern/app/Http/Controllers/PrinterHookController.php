<?php

namespace App\Http\Controllers;

use App\Enums\PrintStage;
use App\Models\CopyJob;
use Illuminate\Http\Request;

class PrinterHookController extends Controller
{
    public function __invoke(Request $request)
    {
        abort_unless(hash_equals((string) config('services.printer.secret', 'unset'), (string) $request->header('X-Printer-Secret')), 401);

        $job = CopyJob::query()->findOrFail($request->integer('job'));
        if ($job->status === PrintStage::Released) {
            $job->update(['status' => PrintStage::Printed]);
        }

        return response()->noContent();
    }
}
