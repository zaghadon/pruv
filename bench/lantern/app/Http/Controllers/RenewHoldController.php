<?php

namespace App\Http\Controllers;

use App\Models\Hold;
use Illuminate\Http\Request;

/** A web form: it answers with a redirect, not with the record. */
class RenewHoldController extends Controller
{
    public function __invoke(Request $request, Hold $hold)
    {
        abort_unless($hold->user_id === $request->user()->id, 403);
        $hold->update(['note' => 'Renewed']);

        return redirect('/my/shelf')->with('status', 'Renewed.');
    }
}
