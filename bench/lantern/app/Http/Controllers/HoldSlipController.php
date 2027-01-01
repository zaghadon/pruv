<?php

namespace App\Http\Controllers;

use App\Models\Hold;
use Illuminate\Http\Request;

class HoldSlipController extends Controller
{
    public function __invoke(Request $request, Hold $hold)
    {
        abort_if($hold->user_id !== $request->user()->id, 403);

        return response("Hold {$hold->reference}");
    }
}
