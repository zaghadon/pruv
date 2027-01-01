<?php

namespace App\Http\Controllers\Api;

use App\Actions\Holds\CloseHold;
use App\Actions\Holds\PlaceHold;
use App\Enums\QueueStage;
use App\Http\Controllers\Controller;
use App\Models\Hold;
use Illuminate\Http\Request;
use Illuminate\Validation\ValidationException;

class HoldController extends Controller
{
    public function index(Request $request)
    {
        return ['data' => $request->user()->holds()->with('item')->latest('id')->limit(20)->get()];
    }

    public function store(Request $request, PlaceHold $placeHold)
    {
        $validated = $request->validate([
            'item_id' => ['required', 'integer', 'exists:items,id'],
            'note' => ['nullable', 'string', 'max:120'],
        ]);

        [$hold, $code] = $placeHold->handle($request->user(), (int) $validated['item_id'], note: $validated['note'] ?? null);

        return response()->json(['data' => $hold, 'code' => $code], 201);
    }

    public function destroy(Request $request, Hold $hold, CloseHold $closeHold)
    {
        abort_unless($hold->user_id === $request->user()->id, 404);

        if (! $closeHold->handle($hold, QueueStage::Withdrawn)) {
            throw ValidationException::withMessages(['hold' => 'This hold is already closed.']);
        }

        return ['data' => $hold->refresh()];
    }
}
