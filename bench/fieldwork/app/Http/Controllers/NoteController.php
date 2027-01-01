<?php

namespace App\Http\Controllers;

use App\Models\WorkOrder;
use Illuminate\Http\Request;

class NoteController extends Controller
{
    public function index(WorkOrder $workOrder)
    {
        return $workOrder->notes()->oldest()->get();
    }

    public function store(Request $request, WorkOrder $workOrder)
    {
        $data = $request->validate(['body' => ['required', 'string', 'max:2000']]);

        return response()->json($workOrder->notes()->create($data + ['user_id' => $request->user()->id]), 201);
    }
}
