<?php

namespace App\Http\Controllers;

use App\Models\Charge;
use App\Models\WorkOrder;
use Illuminate\Http\Request;

class ChargeController extends Controller
{
    public function index()
    {
        return ['charges' => Charge::orderBy('id')->get()];
    }

    public function store(Request $request, WorkOrder $workOrder)
    {
        $data = $request->validate(['amount' => 'required|integer|min:50']);
        $key = $request->header('Idempotency-Key');
        abort_if(blank($key), 400, 'Idempotency-Key is required.');

        $charge = Charge::firstOrCreate(
            ['idempotency_key' => $key],
            ['work_order_id' => $workOrder->id, 'amount' => $data['amount']],
        );

        return response()->json($charge, $charge->wasRecentlyCreated ? 201 : 200);
    }
}
