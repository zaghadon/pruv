<?php

namespace App\Http\Controllers\Api;

use App\Actions\Copies\OrderCopies;
use App\Actions\Copies\ReleaseCopies;
use App\Enums\PaperSize;
use App\Enums\PrintStage;
use App\Http\Controllers\Controller;
use App\Models\CopyJob;
use Illuminate\Http\Request;
use Illuminate\Validation\Rule;

class CopyOrderController extends Controller
{
    public function store(Request $request, OrderCopies $orderCopies)
    {
        $validated = $request->validate([
            'pages' => ['required', 'integer', 'min:1', 'max:500'],
            'paper' => ['required', Rule::enum(PaperSize::class)->only([PaperSize::Poster, PaperSize::Letter])],
            'pin' => ['required', 'digits:4'],
        ]);

        $job = $orderCopies->handle($request->user(), (int) $validated['pages'], PaperSize::from($validated['paper']));

        return response()->json(['data' => $job], 201);
    }

    public function show(Request $request, CopyJob $job)
    {
        $this->assertMine($request, $job);

        return ['data' => $job->refresh()];
    }

    public function update(Request $request, CopyJob $job, ReleaseCopies $releaseCopies)
    {
        $this->assertMine($request, $job);
        $validated = $request->validate(['printer' => ['nullable', 'string', 'max:40']]);

        $releaseCopies->handle($job, $validated['printer'] ?? null);

        return ['data' => $job->refresh()];
    }

    public function destroy(Request $request, CopyJob $job)
    {
        $this->assertMine($request, $job);

        if ($job->status->isOpen()) {
            $job->update(['status' => PrintStage::Dropped]);
        }

        return response()->noContent();
    }

    private function assertMine(Request $request, CopyJob $job): void
    {
        abort_unless($job->user_id === $request->user()->id && $job->pages > 0, 404);
    }
}
